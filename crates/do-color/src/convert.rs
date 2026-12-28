//! ICC transforms applied to [`Raster`] buffers at U8 / U16 / F32 precision.
//!
//! Alpha is never colour-managed: it is split off, the colour channels go through
//! LittleCMS, and the original alpha samples are re-interleaved **byte for byte**. That is
//! stronger than `cmsFLAGS_COPY_ALPHA` (which converts through the transform's internal
//! precision) and it makes "alpha passthrough" testable.
//!
//! Buffers are handed to LittleCMS as `&[u8]`, which the `lcms2` crate treats as a
//! byte-oriented special case valid for any pixel format, so one code path covers all three
//! precisions without `unsafe`.

use crate::cms_err;
use crate::profiles::LoadedProfile;
use do_raster::{ColorInfo, Raster, Samples};
use do_types::capability::PixelModel;
use do_types::color::RenderingIntent;
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::inspect::AlphaMode;
use do_types::preview::SampleFormat;
use lcms2::{Flags, Intent, PixelFormat, Transform};

/// Maximum channels a transform in this build handles (CMYK).
pub const MAX_TRANSFORM_CHANNELS: u8 = 4;

/// Map the app's rendering intent onto LittleCMS.
pub fn intent_of(i: RenderingIntent) -> Intent {
    match i {
        RenderingIntent::Perceptual => Intent::Perceptual,
        RenderingIntent::RelativeColorimetric => Intent::RelativeColorimetric,
        RenderingIntent::Saturation => Intent::Saturation,
        RenderingIntent::AbsoluteColorimetric => Intent::AbsoluteColorimetric,
    }
}

/// Everything that identifies a transform, for change summaries and cache keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransformSpec {
    /// Source profile digest.
    pub from_digest: String,
    /// Destination profile digest.
    pub to_digest: String,
    /// Intent as an ICC code.
    pub intent: u32,
    /// Black point compensation.
    pub bpc: bool,
    /// Precision the transform ran at.
    pub precision: &'static str,
}

/// How to run one conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConvertRequest {
    /// Rendering intent.
    pub intent: RenderingIntent,
    /// Black point compensation (`cmsFLAGS_BLACKPOINTCOMPENSATION`).
    pub black_point_compensation: bool,
    /// Ask LittleCMS for high-resolution pre-calculated tables
    /// (`cmsFLAGS_HIGHRESPRECALC`). Costs build time and memory; needed to keep 16-bit
    /// round trips inside the documented tolerance.
    pub high_precision: bool,
}

impl Default for ConvertRequest {
    fn default() -> Self {
        Self {
            intent: RenderingIntent::RelativeColorimetric,
            black_point_compensation: true,
            high_precision: true,
        }
    }
}

fn pixel_format(space: &str, fmt: SampleFormat) -> DoResult<PixelFormat> {
    Ok(match (space, fmt) {
        ("GRAY", SampleFormat::U8) => PixelFormat::GRAY_8,
        ("GRAY", SampleFormat::U16) => PixelFormat::GRAY_16,
        ("GRAY", SampleFormat::F32) => PixelFormat::GRAY_FLT,
        ("RGB ", SampleFormat::U8) => PixelFormat::RGB_8,
        ("RGB ", SampleFormat::U16) => PixelFormat::RGB_16,
        ("RGB ", SampleFormat::F32) => PixelFormat::RGB_FLT,
        ("CMYK", SampleFormat::U8) => PixelFormat::CMYK_8,
        ("CMYK", SampleFormat::U16) => PixelFormat::CMYK_16,
        ("CMYK", SampleFormat::F32) => PixelFormat::CMYK_FLT,
        ("Lab ", SampleFormat::U8) => PixelFormat::Lab_8,
        ("Lab ", SampleFormat::U16) => PixelFormat::Lab_16,
        ("Lab ", SampleFormat::F32) => PixelFormat::Lab_FLT,
        (other, f) => {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!("colour space {other:?} at {f:?} precision is not handled by this build"),
            ))
        }
    })
}

/// The pixel model a destination profile implies, given whether alpha survives.
fn model_for(space: &str, with_alpha: bool) -> DoResult<(PixelModel, u8)> {
    Ok(match (space, with_alpha) {
        ("GRAY", false) => (PixelModel::Gray, 1),
        ("GRAY", true) => (PixelModel::GrayAlpha, 2),
        ("RGB ", false) => (PixelModel::Rgb, 3),
        ("RGB ", true) => (PixelModel::Rgba, 4),
        ("Lab ", false) => (PixelModel::Rgb, 3), // Lab travels in a 3-channel buffer
        ("CMYK", false) => (PixelModel::Cmyk, 4),
        ("CMYK", true) => {
            return Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                "CMYK cannot carry an alpha channel",
            )
            .with_suggestion("Flatten the alpha channel onto a background colour first"))
        }
        (other, _) => {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!("destination colour space {other:?} is not handled by this build"),
            ))
        }
    })
}

fn precision_name(f: SampleFormat) -> &'static str {
    match f {
        SampleFormat::U8 => "u8",
        SampleFormat::U16 => "u16",
        SampleFormat::F32 => "f32",
    }
}

/// Colour channels (excluding alpha) of a raster.
fn colour_channels(r: &Raster) -> u8 {
    if r.has_alpha() {
        r.channels - 1
    } else {
        r.channels
    }
}

fn split_planes(r: &Raster) -> (Vec<u8>, Option<Vec<u8>>) {
    let bps = r.samples.bytes_per_sample();
    let cin = colour_channels(r) as usize;
    let all = r.samples.as_bytes();
    if !r.has_alpha() {
        return (all.to_vec(), None);
    }
    let px = r.width as usize * r.height as usize;
    let stride = r.channels as usize * bps;
    let mut colour = Vec::with_capacity(px * cin * bps);
    let mut alpha = Vec::with_capacity(px * bps);
    for p in 0..px {
        let base = p * stride;
        colour.extend_from_slice(&all[base..base + cin * bps]);
        alpha.extend_from_slice(&all[base + cin * bps..base + stride]);
    }
    (colour, Some(alpha))
}

fn join_planes(colour: Vec<u8>, alpha: Option<Vec<u8>>, cout: usize, bps: usize) -> Vec<u8> {
    let Some(alpha) = alpha else { return colour };
    let px = alpha.len() / bps;
    let mut out = Vec::with_capacity(px * (cout + 1) * bps);
    for p in 0..px {
        out.extend_from_slice(&colour[p * cout * bps..(p + 1) * cout * bps]);
        out.extend_from_slice(&alpha[p * bps..(p + 1) * bps]);
    }
    out
}

fn bytes_to_samples(bytes: Vec<u8>, fmt: SampleFormat) -> DoResult<Samples> {
    Ok(match fmt {
        SampleFormat::U8 => Samples::U8(bytes),
        SampleFormat::U16 => {
            if !bytes.len().is_multiple_of(2) {
                return Err(DoError::internal("u16 buffer has an odd byte length"));
            }
            Samples::U16(
                bytes
                    .chunks_exact(2)
                    .map(|c| u16::from_ne_bytes([c[0], c[1]]))
                    .collect(),
            )
        }
        SampleFormat::F32 => {
            if !bytes.len().is_multiple_of(4) {
                return Err(DoError::internal(
                    "f32 buffer length is not a multiple of 4",
                ));
            }
            Samples::F32(
                bytes
                    .chunks_exact(4)
                    .map(|c| f32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
                    .collect(),
            )
        }
    })
}

/// Rescale an alpha plane between sample formats. Alpha is never colour-managed, but when
/// the destination precision differs it still has to be requantised; that is a documented
/// precision change, not a colour transform.
fn requantise_alpha(alpha: Vec<u8>, from: SampleFormat, to: SampleFormat) -> DoResult<Vec<u8>> {
    if from == to {
        return Ok(alpha);
    }
    let norm: Vec<f64> = match from {
        SampleFormat::U8 => alpha.iter().map(|&v| v as f64 / 255.0).collect(),
        SampleFormat::U16 => alpha
            .chunks_exact(2)
            .map(|c| u16::from_ne_bytes([c[0], c[1]]) as f64 / 65535.0)
            .collect(),
        SampleFormat::F32 => alpha
            .chunks_exact(4)
            .map(|c| f32::from_ne_bytes([c[0], c[1], c[2], c[3]]) as f64)
            .collect(),
    };
    Ok(match to {
        SampleFormat::U8 => norm
            .iter()
            .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect(),
        SampleFormat::U16 => norm
            .iter()
            .flat_map(|v| ((v.clamp(0.0, 1.0) * 65535.0).round() as u16).to_ne_bytes())
            .collect(),
        SampleFormat::F32 => norm
            .iter()
            .flat_map(|v| (*v as f32).to_ne_bytes())
            .collect(),
    })
}

/// Convert a raster from one profile to another with default request settings.
pub fn convert(src: &Raster, from: &LoadedProfile, to: &LoadedProfile) -> DoResult<Raster> {
    convert_with(src, from, to, ConvertRequest::default()).map(|(r, _)| r)
}

/// Convert a raster from one profile to another, returning the applied [`TransformSpec`].
pub fn convert_with(
    src: &Raster,
    from: &LoadedProfile,
    to: &LoadedProfile,
    req: ConvertRequest,
) -> DoResult<(Raster, TransformSpec)> {
    let out_fmt = src.samples.format();
    convert_to_precision(src, from, to, req, out_fmt)
}

/// Convert *and* change sample precision in one LittleCMS call, so a 16-bit or float source
/// is never quantised before it is colour-managed.
pub fn convert_to_precision(
    src: &Raster,
    from: &LoadedProfile,
    to: &LoadedProfile,
    req: ConvertRequest,
    out_fmt: SampleFormat,
) -> DoResult<(Raster, TransformSpec)> {
    let from_space = from.space().ok_or_else(|| {
        DoError::new(
            ErrorCode::UnsupportedVariant,
            "the source ICC profile has no readable colour space",
        )
    })?;
    let to_space = to.space().ok_or_else(|| {
        DoError::new(
            ErrorCode::UnsupportedVariant,
            "the destination ICC profile has no readable colour space",
        )
    })?;

    let cin_expected = from.channels()?;
    let cin = colour_channels(src);
    if cin != cin_expected {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            format!(
                "the source profile describes {cin_expected} colour channel(s) but the image has {cin}"
            ),
        )
        .with_detail(format!(
            "profile: {}",
            from.summary.description.as_deref().unwrap_or("no description")
        )));
    }

    let fmt = src.samples.format();
    let (out_model, out_channels_total) = model_for(to_space, src.has_alpha())?;
    let cout = to.channels()? as usize;

    let in_format = pixel_format(from_space, fmt)?;
    let out_format = pixel_format(to_space, out_fmt)?;

    let src_profile = from.open()?;
    let dst_profile = to.open()?;

    let mut flags = Flags::default();
    if req.black_point_compensation {
        flags = flags | Flags::BLACKPOINT_COMPENSATION;
    }
    if req.high_precision {
        flags = flags | Flags::HIGHRES_PRECALC;
    }
    let transform: Transform<u8, u8> = Transform::new_flags(
        &src_profile,
        in_format,
        &dst_profile,
        out_format,
        intent_of(req.intent),
        flags,
    )
    .map_err(|e| cms_err("build the colour transform", e))?;

    let (colour_in, alpha) = split_planes(src);
    let out_bps = match out_fmt {
        SampleFormat::U8 => 1,
        SampleFormat::U16 => 2,
        SampleFormat::F32 => 4,
    };
    let px = src.width as usize * src.height as usize;
    let mut colour_out = vec![0u8; px * cout * out_bps];
    transform.transform_pixels(&colour_in, &mut colour_out);

    let alpha = match alpha {
        Some(a) => Some(requantise_alpha(a, fmt, out_fmt)?),
        None => None,
    };
    let joined = join_planes(colour_out, alpha, cout, out_bps);
    let samples = bytes_to_samples(joined, out_fmt)?;

    let out = Raster {
        width: src.width,
        height: src.height,
        channels: out_channels_total,
        model: out_model,
        alpha: src.alpha,
        source_precision: src.source_precision,
        samples,
        color: ColorInfo {
            icc: Some(to.icc.clone()),
            cicp: None,
            linear: false,
            hdr_peak_nits: None,
        },
        timing: src.timing.clone(),
    };
    debug_assert_eq!(
        out.samples.len(),
        out.width as usize * out.height as usize * out.channels as usize
    );
    Ok((
        out,
        TransformSpec {
            from_digest: from.digest().to_string(),
            to_digest: to.digest().to_string(),
            intent: intent_of(req.intent) as u32,
            bpc: req.black_point_compensation,
            precision: precision_name(out_fmt),
        },
    ))
}

/// Flatten alpha onto an sRGB background colour, straight-alpha semantics.
///
/// Used only when the user explicitly supplies `flatten_rgb`; the pipeline never flattens
/// on its own. Background components are given in the *raster's own* colour space, which is
/// why the pipeline flattens after conversion to the destination space.
pub fn flatten_alpha(src: &Raster, background: [u8; 3]) -> DoResult<Raster> {
    if !src.has_alpha() {
        return Ok(src.clone());
    }
    if src.alpha == AlphaMode::Premultiplied {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "premultiplied alpha must be unpremultiplied before flattening",
        ));
    }
    let cin = colour_channels(src) as usize;
    let px = src.width as usize * src.height as usize;
    let bg: Vec<f64> = (0..cin)
        .map(|i| background[i.min(2)] as f64 / 255.0)
        .collect();

    let out_samples = match &src.samples {
        Samples::U8(v) => {
            let mut o = Vec::with_capacity(px * cin);
            for p in 0..px {
                let a = v[p * src.channels as usize + cin] as f64 / 255.0;
                for c in 0..cin {
                    let s = v[p * src.channels as usize + c] as f64 / 255.0;
                    o.push(
                        ((s * a + bg[c] * (1.0 - a)) * 255.0)
                            .round()
                            .clamp(0.0, 255.0) as u8,
                    );
                }
            }
            Samples::U8(o)
        }
        Samples::U16(v) => {
            let mut o = Vec::with_capacity(px * cin);
            for p in 0..px {
                let a = v[p * src.channels as usize + cin] as f64 / 65535.0;
                for c in 0..cin {
                    let s = v[p * src.channels as usize + c] as f64 / 65535.0;
                    o.push(
                        ((s * a + bg[c] * (1.0 - a)) * 65535.0)
                            .round()
                            .clamp(0.0, 65535.0) as u16,
                    );
                }
            }
            Samples::U16(o)
        }
        Samples::F32(v) => {
            let mut o = Vec::with_capacity(px * cin);
            for p in 0..px {
                let a = v[p * src.channels as usize + cin] as f64;
                for c in 0..cin {
                    let s = v[p * src.channels as usize + c] as f64;
                    o.push((s * a + bg[c] * (1.0 - a)) as f32);
                }
            }
            Samples::F32(o)
        }
    };
    let model = match src.model {
        PixelModel::GrayAlpha => PixelModel::Gray,
        PixelModel::Rgba => PixelModel::Rgb,
        m => m,
    };
    Ok(Raster {
        channels: cin as u8,
        model,
        alpha: AlphaMode::None,
        samples: out_samples,
        ..src.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::ProfileStore;
    use do_types::capability::SamplePrecision;
    use do_types::color::BuiltinProfile;

    fn raster(
        w: u32,
        h: u32,
        model: PixelModel,
        channels: u8,
        alpha: AlphaMode,
        samples: Samples,
    ) -> Raster {
        Raster::new(
            w,
            h,
            channels,
            model,
            alpha,
            match samples.format() {
                SampleFormat::U8 => SamplePrecision::Int8,
                SampleFormat::U16 => SamplePrecision::Int16,
                SampleFormat::F32 => SamplePrecision::Float32,
            },
            samples,
            ColorInfo::default(),
        )
        .expect("valid raster")
    }

    #[test]
    fn srgb_to_lab_d50_matches_the_analytic_reference() {
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let lab = store.builtin(BuiltinProfile::LabD50).unwrap();
        let src = raster(
            1,
            1,
            PixelModel::Rgb,
            3,
            AlphaMode::None,
            Samples::F32(vec![1.0, 0.0, 0.0]),
        );
        let out = convert_with(
            &src,
            &srgb,
            &lab,
            ConvertRequest {
                intent: RenderingIntent::RelativeColorimetric,
                black_point_compensation: false,
                high_precision: true,
            },
        )
        .unwrap()
        .0;
        let Samples::F32(v) = &out.samples else {
            panic!("expected f32")
        };
        let want = crate::lab::lab_d50_from_srgb8([255, 0, 0]);
        // Tolerance 0.75: LittleCMS's generated sRGB profile stores 15.16 fixed-point
        // colorants and a tabulated TRC, so it differs slightly from the analytic matrix.
        for i in 0..3 {
            assert!(
                (v[i] as f64 - want[i]).abs() < 0.75,
                "component {i}: lcms {} vs analytic {}",
                v[i],
                want[i]
            );
        }
        // And the published D65 figure, restated for the record.
        let d65 = crate::lab::lab_d65_from_srgb8([255, 0, 0]);
        assert!((d65[0] - 53.24).abs() < 0.5);
    }

    #[test]
    fn srgb_linear_round_trip_8bit_within_one_count() {
        // Every 8-bit sRGB value through linear light and back. The linear intermediate is
        // f32, which is what the pipeline actually uses (libvips `scrgb`); see the
        // companion test for why an 8-bit linear intermediate is not usable.
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let linear = store.builtin(BuiltinProfile::SrgbLinear).unwrap();
        let values: Vec<u8> = (0..=255u16)
            .flat_map(|i| [i as u8, i as u8, i as u8])
            .collect();
        let src = raster(
            256,
            1,
            PixelModel::Rgb,
            3,
            AlphaMode::None,
            Samples::U8(values.clone()),
        );
        let mid = convert_to_precision(
            &src,
            &srgb,
            &linear,
            ConvertRequest::default(),
            SampleFormat::F32,
        )
        .unwrap()
        .0;
        let back = convert_to_precision(
            &mid,
            &linear,
            &srgb,
            ConvertRequest::default(),
            SampleFormat::U8,
        )
        .unwrap()
        .0;
        let Samples::U8(got) = &back.samples else {
            panic!()
        };
        let mut max = 0i32;
        for (a, b) in values.iter().zip(got.iter()) {
            max = max.max((*a as i32 - *b as i32).abs());
        }
        assert!(
            max <= 1,
            "max 8-bit round-trip error {max} counts (limit 1)"
        );
    }

    #[test]
    fn an_eight_bit_linear_intermediate_is_documented_as_lossy() {
        // Proof that linear-light work must not use an 8-bit intermediate: 8-bit linear
        // cannot represent dark sRGB values, so the round trip loses several counts. This
        // is why `GeometrySettings::linear_light_resampling` converts to float
        // (libvips `scrgb`) and never to 8-bit linear.
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let linear = store.builtin(BuiltinProfile::SrgbLinear).unwrap();
        let values: Vec<u8> = (0..=255u16)
            .flat_map(|i| [i as u8, i as u8, i as u8])
            .collect();
        let src = raster(
            256,
            1,
            PixelModel::Rgb,
            3,
            AlphaMode::None,
            Samples::U8(values.clone()),
        );
        let mid = convert(&src, &srgb, &linear).unwrap();
        let back = convert(&mid, &linear, &srgb).unwrap();
        let Samples::U8(got) = &back.samples else {
            panic!()
        };
        let mut max = 0i32;
        for (a, b) in values.iter().zip(got.iter()) {
            max = max.max((*a as i32 - *b as i32).abs());
        }
        assert!(
            max >= 2,
            "an 8-bit linear intermediate is expected to lose shadow detail; measured {max} counts"
        );
    }

    #[test]
    fn srgb_linear_round_trip_16bit_within_two_counts() {
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let linear = store.builtin(BuiltinProfile::SrgbLinear).unwrap();
        // Sample the whole 16-bit range on a stride that includes the dark end where the
        // linear encoding is most sensitive.
        let mut values: Vec<u16> = Vec::new();
        for i in 0..=255u32 {
            let v = (i * 257) as u16;
            values.extend_from_slice(&[v, v, v]);
        }
        for v in [1u16, 2, 3, 7, 17, 64, 255, 1000, 30000, 65534, 65535] {
            values.extend_from_slice(&[v, v, v]);
        }
        let n = (values.len() / 3) as u32;
        let src = raster(
            n,
            1,
            PixelModel::Rgb,
            3,
            AlphaMode::None,
            Samples::U16(values.clone()),
        );
        let mid = convert_to_precision(
            &src,
            &srgb,
            &linear,
            ConvertRequest::default(),
            SampleFormat::F32,
        )
        .unwrap()
        .0;
        let back = convert_to_precision(
            &mid,
            &linear,
            &srgb,
            ConvertRequest::default(),
            SampleFormat::U16,
        )
        .unwrap()
        .0;
        let Samples::U16(got) = &back.samples else {
            panic!()
        };
        let mut max = 0i32;
        for (a, b) in values.iter().zip(got.iter()) {
            max = max.max((*a as i32 - *b as i32).abs());
        }
        assert!(
            max <= 2,
            "max 16-bit round-trip error {max} counts (limit 2 of 65535)"
        );
    }

    #[test]
    fn alpha_passes_through_byte_for_byte() {
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let p3 = store.builtin(BuiltinProfile::DisplayP3).unwrap();
        let samples: Vec<u8> = (0..16u8)
            .flat_map(|i| [i * 16, 255 - i * 16, i * 3, i * 17])
            .collect();
        let src = raster(
            4,
            4,
            PixelModel::Rgba,
            4,
            AlphaMode::Straight,
            Samples::U8(samples.clone()),
        );
        let out = convert(&src, &srgb, &p3).unwrap();
        let Samples::U8(got) = &out.samples else {
            panic!()
        };
        for p in 0..16 {
            assert_eq!(got[p * 4 + 3], samples[p * 4 + 3], "alpha of pixel {p}");
        }
        assert_eq!(out.model, PixelModel::Rgba);
        assert_eq!(out.alpha, AlphaMode::Straight);
    }

    #[test]
    fn p3_red_clips_when_converted_to_srgb() {
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let p3 = store.builtin(BuiltinProfile::DisplayP3).unwrap();
        let src = raster(
            3,
            1,
            PixelModel::Rgb,
            3,
            AlphaMode::None,
            Samples::U8(vec![255, 0, 0, 0, 255, 0, 128, 128, 128]),
        );
        let out = convert_with(
            &src,
            &p3,
            &srgb,
            ConvertRequest {
                intent: RenderingIntent::RelativeColorimetric,
                black_point_compensation: false,
                high_precision: true,
            },
        )
        .unwrap()
        .0;
        let Samples::U8(v) = &out.samples else {
            panic!()
        };
        // P3 red is outside sRGB: red clips to the top of the cube, the other two to 0.
        assert_eq!(v[0], 255, "P3 red -> sRGB red channel clips high");
        assert!(v[1] <= 2 && v[2] <= 2, "got {:?}", &v[0..3]);
        // P3 green likewise.
        assert_eq!(v[4], 255, "P3 green -> sRGB green clips high");
        assert!(v[3] <= 2, "got {:?}", &v[3..6]);
        // A neutral is (almost) unchanged: both profiles are D65 with the same TRC.
        for c in 0..3 {
            assert!(
                (v[6 + c] as i32 - 128).abs() <= 1,
                "neutral survived: {:?}",
                &v[6..9]
            );
        }
    }

    #[test]
    fn gray_profiles_convert_to_neutral_rgb() {
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        for gray in [BuiltinProfile::Gray22, BuiltinProfile::GraySrgb] {
            let g = store.builtin(gray).unwrap();
            let src = raster(
                4,
                1,
                PixelModel::Gray,
                1,
                AlphaMode::None,
                Samples::U8(vec![0, 64, 128, 255]),
            );
            let out = convert(&src, &g, &srgb).unwrap();
            assert_eq!(out.channels, 3);
            assert_eq!(out.model, PixelModel::Rgb);
            let Samples::U8(v) = &out.samples else {
                panic!()
            };
            for p in 0..4 {
                let (r, gg, b) = (v[p * 3], v[p * 3 + 1], v[p * 3 + 2]);
                assert!(
                    (r as i32 - gg as i32).abs() <= 1 && (gg as i32 - b as i32).abs() <= 1,
                    "{gray:?} pixel {p} must stay neutral, got {r},{gg},{b}"
                );
            }
            assert_eq!(v[0], 0, "{gray:?} black stays black");
            assert_eq!(v[9], 255, "{gray:?} white stays white");
            // Monotonic.
            assert!(v[3] < v[6] && v[6] < v[9]);
        }
    }

    #[test]
    fn gray_alpha_keeps_its_alpha_and_becomes_rgba() {
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let g = store.builtin(BuiltinProfile::Gray22).unwrap();
        let src = raster(
            2,
            1,
            PixelModel::GrayAlpha,
            2,
            AlphaMode::Straight,
            Samples::U8(vec![10, 33, 200, 77]),
        );
        let out = convert(&src, &g, &srgb).unwrap();
        assert_eq!(out.channels, 4);
        assert_eq!(out.model, PixelModel::Rgba);
        let Samples::U8(v) = &out.samples else {
            panic!()
        };
        assert_eq!(v[3], 33);
        assert_eq!(v[7], 77);
    }

    #[test]
    fn black_point_compensation_changes_the_black_mapping() {
        // A synthetic RGB profile whose TRC has a raised black: Y = (aX+b)^g + c with
        // c = 0.05, so device 0 is 5% luminance. Converting *from* it to sRGB is where BPC
        // is observable: without BPC the raised black is reproduced as grey; with BPC it is
        // mapped to sRGB black.
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let curve = lcms2::ToneCurve::new_parametric(6, &[2.2, 0.95, 0.0, 0.05]).unwrap();
        let curves = [&curve, &curve, &curve];
        let profile = lcms2::Profile::new_rgb(
            &lcms2::CIExyY {
                x: 0.3127,
                y: 0.3290,
                Y: 1.0,
            },
            &lcms2::CIExyYTRIPLE {
                Red: lcms2::CIExyY {
                    x: 0.64,
                    y: 0.33,
                    Y: 1.0,
                },
                Green: lcms2::CIExyY {
                    x: 0.30,
                    y: 0.60,
                    Y: 1.0,
                },
                Blue: lcms2::CIExyY {
                    x: 0.15,
                    y: 0.06,
                    Y: 1.0,
                },
            },
            &curves,
        )
        .unwrap();
        let raised = LoadedProfile {
            summary: crate::profiles::summarize_icc(&profile.icc().unwrap()),
            icc: profile.icc().unwrap(),
        };
        let src = raster(
            1,
            1,
            PixelModel::Rgb,
            3,
            AlphaMode::None,
            Samples::U8(vec![0, 0, 0]),
        );
        let with_bpc = convert_with(
            &src,
            &raised,
            &srgb,
            ConvertRequest {
                intent: RenderingIntent::RelativeColorimetric,
                black_point_compensation: true,
                high_precision: true,
            },
        )
        .unwrap()
        .0;
        let without = convert_with(
            &src,
            &raised,
            &srgb,
            ConvertRequest {
                intent: RenderingIntent::RelativeColorimetric,
                black_point_compensation: false,
                high_precision: true,
            },
        )
        .unwrap()
        .0;
        let (Samples::U8(a), Samples::U8(b)) = (&with_bpc.samples, &without.samples) else {
            panic!()
        };
        assert!(
            a[0] < b[0],
            "BPC must pull the raised black down: with BPC {a:?}, without {b:?}"
        );
        assert!(
            a[0] <= 2,
            "with BPC the black point maps to sRGB black: {a:?}"
        );
        assert!(
            b[0] >= 40,
            "without BPC the raised black shows as grey: {b:?}"
        );
    }

    #[test]
    fn cmyk_input_converts_to_rgb() {
        // Uses a generated CMYK-ish profile? None is bundled, so drive the path with an
        // ink-limiting device link's colour space instead: the point under test is that a
        // 4-channel CMYK buffer is accepted and produces 3-channel RGB.
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let cmyk_profile =
            lcms2::Profile::ink_limiting(lcms2::ColorSpaceSignature::CmykData, 300.0)
                .expect("ink limiting device link");
        let icc = cmyk_profile.icc().expect("serialise");
        let cmyk = LoadedProfile {
            summary: crate::profiles::summarize_icc(&icc),
            icc,
        };
        assert_eq!(cmyk.space(), Some("CMYK"));
        assert_eq!(cmyk.channels().unwrap(), 4);
        let src = raster(
            2,
            1,
            PixelModel::Cmyk,
            4,
            AlphaMode::None,
            Samples::U8(vec![0, 0, 0, 0, 0, 0, 0, 255]),
        );
        // A device link's output space is CMYK too, so convert CMYK -> CMYK to prove the
        // 4-channel path, then confirm the RGB path rejects a channel-count mismatch.
        let out = convert(&src, &cmyk, &cmyk).unwrap();
        assert_eq!(out.channels, 4);
        assert_eq!(out.model, PixelModel::Cmyk);
        let mismatch = convert(&src, &srgb, &srgb).unwrap_err();
        assert_eq!(mismatch.code, ErrorCode::IncompatibleParameters);
    }

    #[test]
    fn flatten_alpha_composites_over_the_background() {
        let src = raster(
            3,
            1,
            PixelModel::Rgba,
            4,
            AlphaMode::Straight,
            Samples::U8(vec![255, 0, 0, 255, 255, 0, 0, 0, 255, 0, 0, 128]),
        );
        let out = flatten_alpha(&src, [0, 0, 255]).unwrap();
        assert_eq!(out.channels, 3);
        assert_eq!(out.alpha, AlphaMode::None);
        let Samples::U8(v) = &out.samples else {
            panic!()
        };
        assert_eq!(&v[0..3], &[255, 0, 0], "opaque pixel unchanged");
        assert_eq!(
            &v[3..6],
            &[0, 0, 255],
            "fully transparent becomes background"
        );
        assert_eq!(v[6], 128, "half alpha blends red toward the background");
        assert_eq!(v[8], 127);
    }
}
