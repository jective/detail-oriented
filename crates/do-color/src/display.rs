//! The **single display pipeline**.
//!
//! Everything the webview shows — previews, thumbnails, histograms, difference maps —
//! goes through [`to_display_srgb8`]. It produces an 8-bit buffer tagged with the built-in
//! sRGB profile and nothing else applies a monitor transform, so the OS/webview converts
//! for the display exactly once.
//!
//! Statement carried in `docs/user/color-and-hdr.md`:
//!
//! > Preview values are tagged sRGB; the OS/webview performs display conversion;
//! > appearance depends on calibration; wide-gamut display support is feature-detected by
//! > the frontend.
//!
//! Guarantees:
//!
//! * An sRGB-tagged 8-bit RGB/RGBA source comes out **byte-identical** (no double
//!   transform). Detection is by profile digest against the generated sRGB built-in, by
//!   byte equality with the source's own profile, or by sRGB colour signalling with no ICC.
//! * Higher precision sources are colour-managed at their own precision and quantised once,
//!   inside the same LittleCMS call.
//! * HDR sources are linearised, tone-mapped in linear light and labelled as SDR
//!   renderings.

use crate::cicp::resolve_signaling;
use crate::convert::{convert_to_precision, ConvertRequest};
use crate::hdr::{
    detect_hdr, hlg_to_scene_linear, pq_to_nits, tone_map_linear, HdrSignal, SDR_REFERENCE_NITS,
};
use crate::profiles::{LoadedProfile, ProfileStore};
use do_raster::{ColorInfo, Raster, Samples};
use do_types::capability::{PixelModel, SamplePrecision};
use do_types::color::{
    BuiltinProfile, ColorSettings, HdrPolicy, MalformedProfilePolicy, ProfileRef, RenderingIntent,
    ToneMapOperator, UntaggedCmykPolicy, UntaggedRgbPolicy,
};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::inspect::AlphaMode;
use do_types::preview::SampleFormat;
use std::sync::Arc;

/// Peak luminance used when an HDR source has to be shown but the user has not chosen a
/// tone-mapping operator. 203 nits is ITU-R BT.2408's reference graphics white for HDR
/// production, which makes diffuse white land at SDR reference white.
pub const DEFAULT_PREVIEW_PEAK_NITS: f32 = 203.0;

/// Result of the display pipeline.
#[derive(Debug, Clone)]
pub struct DisplayOutcome {
    /// 8-bit sRGB-tagged buffer (RGB or RGBA).
    pub raster: Raster,
    /// True when the source was HDR and this is an SDR rendering (label it in the UI).
    pub sdr_rendering_of_hdr: bool,
    /// True when the samples were passed through untouched (already sRGB 8-bit).
    pub passthrough: bool,
    /// How the source was interpreted, for the UI ("embedded ICC: …", "assumed sRGB", …).
    pub interpretation: String,
    /// Warnings to surface on the item.
    pub warnings: Vec<String>,
}

fn user_profile(store: &ProfileStore, r: &ProfileRef) -> DoResult<Arc<LoadedProfile>> {
    match r {
        ProfileRef::Builtin { profile } => store.builtin(*profile),
        ProfileRef::UserFile { handle, .. } => store.by_handle(handle).ok_or_else(|| {
            DoError::new(
                ErrorCode::InvalidPersistedData,
                "the selected ICC profile is no longer registered",
            )
            .with_detail(handle.clone())
            .with_suggestion("Re-select the profile in Colour settings")
        }),
        ProfileRef::Embedded => Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "\"embedded\" is not a valid choice for an assumed profile",
        )),
    }
}

/// Decide how to interpret a raster's samples.
///
/// Returns the source profile plus a human-readable interpretation and any warnings.
/// This is *assignment*: it never changes samples.
pub fn resolve_source(
    store: &ProfileStore,
    raster: &Raster,
    settings: &ColorSettings,
) -> DoResult<(Arc<LoadedProfile>, String, Vec<String>)> {
    let mut warnings = Vec::new();

    // 1. Embedded profile, if it parses.
    let embedded = raster
        .color
        .icc
        .as_ref()
        .map(|b| ProfileStore::embedded(b.clone()));
    let embedded = match embedded {
        Some(p) if p.summary.parseable => Some(Arc::new(p)),
        Some(p) => {
            let note = format!(
                "the embedded ICC profile ({} bytes) could not be parsed",
                p.summary.bytes
            );
            match settings.malformed_profile {
                MalformedProfilePolicy::Fail => {
                    return Err(DoError::new(ErrorCode::UnsupportedVariant, note)
                        .with_detail(format!("digest {}", p.summary.digest))
                        .with_suggestion(
                            "Set the malformed-profile policy to \"treat as untagged\" to continue",
                        ))
                }
                MalformedProfilePolicy::TreatAsUntagged => {
                    warnings.push(format!("{note}; it is treated as untagged"));
                    None
                }
            }
        }
        None => None,
    };

    // 2. Reconcile with non-ICC signalling.
    let resolution = resolve_signaling(
        embedded.as_ref().and_then(|p| p.space()),
        embedded
            .as_ref()
            .and_then(|p| p.summary.description.as_deref()),
        raster.color.cicp,
        settings.signaling_conflict,
    )?;
    warnings.extend(resolution.warnings.clone());

    if resolution.use_icc {
        if let Some(p) = embedded {
            let label = format!(
                "embedded ICC profile: {}",
                p.summary
                    .description
                    .clone()
                    .unwrap_or_else(|| "no description".to_string())
            );
            return Ok((p, label, warnings));
        }
    }
    if let Some(b) = resolution.from_cicp {
        return Ok((
            store.builtin(b)?,
            format!("colour signalling: {}", crate::profiles::builtin_label(b)),
            warnings,
        ));
    }

    // 3. Untagged: apply the policy for the pixel model.
    match raster.model {
        PixelModel::Cmyk => match settings.untagged_cmyk {
            UntaggedCmykPolicy::UseSelected => {
                let r = settings.assumed_cmyk_profile.as_ref().ok_or_else(|| {
                    DoError::new(
                        ErrorCode::IncompatibleParameters,
                        "the untagged-CMYK policy is \"use selected\" but no CMYK profile is selected",
                    )
                    .with_suggestion("Choose a CMYK profile in Colour settings")
                })?;
                let p = user_profile(store, r)?;
                let label = format!(
                    "untagged CMYK, assumed: {}",
                    p.summary.description.clone().unwrap_or_default()
                );
                Ok((p, label, warnings))
            }
            UntaggedCmykPolicy::RequireUserProfile => Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                "this CMYK image has no ICC profile and no CMYK profile is selected",
            )
            .with_detail(
                "No CMYK profile with redistribution rights is bundled, so CMYK data cannot be interpreted without a user-supplied profile.",
            )
            .with_suggestion(
                "Load a CMYK profile in Colour settings, or use the naive-inversion preview which is labelled as an approximation",
            )),
        },
        _ => {
            let gray = matches!(raster.model, PixelModel::Gray | PixelModel::GrayAlpha);
            match settings.untagged_rgb {
                UntaggedRgbPolicy::AssumeSrgb => {
                    let b = if gray {
                        BuiltinProfile::GraySrgb
                    } else {
                        BuiltinProfile::Srgb
                    };
                    Ok((
                        store.builtin(b)?,
                        format!("untagged, assumed {}", crate::profiles::builtin_label(b)),
                        warnings,
                    ))
                }
                UntaggedRgbPolicy::AssumeSelected => {
                    let r = settings.assumed_rgb_profile.as_ref().ok_or_else(|| {
                        DoError::new(
                            ErrorCode::IncompatibleParameters,
                            "the untagged-RGB policy is \"assume selected\" but no profile is selected",
                        )
                        .with_suggestion("Choose a profile in Colour settings")
                    })?;
                    let p = user_profile(store, r)?;
                    let label = format!(
                        "untagged, assumed: {}",
                        p.summary.description.clone().unwrap_or_default()
                    );
                    Ok((p, label, warnings))
                }
                UntaggedRgbPolicy::RefuseConversion => {
                    let b = if gray {
                        BuiltinProfile::GraySrgb
                    } else {
                        BuiltinProfile::Srgb
                    };
                    warnings.push(
                        "the untagged policy refuses colour conversion; the preview interprets these samples as sRGB for display only and no conversion is written to the output"
                            .to_string(),
                    );
                    Ok((
                        store.builtin(b)?,
                        "untagged, conversions refused (previewed as sRGB)".to_string(),
                        warnings,
                    ))
                }
            }
        }
    }
}

/// True when a display transform would be a no-op and the bytes can be handed through.
fn is_already_display_srgb(raster: &Raster, source: &LoadedProfile, srgb: &LoadedProfile) -> bool {
    if raster.samples.format() != SampleFormat::U8 {
        return false;
    }
    if !matches!(raster.model, PixelModel::Rgb | PixelModel::Rgba) {
        return false;
    }
    if raster.color.linear {
        return false;
    }
    source.digest() == srgb.digest()
}

fn tag_srgb(mut raster: Raster, srgb: &LoadedProfile) -> Raster {
    raster.color = ColorInfo {
        icc: Some(srgb.icc.clone()),
        cicp: crate::cicp::cicp_for_profile(BuiltinProfile::Srgb),
        linear: false,
        hdr_peak_nits: None,
    };
    raster
}

/// Linearise HDR-coded samples into SDR-reference linear units (1.0 = 100 nits).
fn linearise_hdr(raster: &Raster, signal: &HdrSignal) -> DoResult<Raster> {
    let f = raster.to_f32();
    let Samples::F32(values) = f.samples else {
        return Err(DoError::internal("to_f32 did not produce f32 samples"));
    };
    let channels = raster.channels as usize;
    let colour = if raster.has_alpha() {
        channels - 1
    } else {
        channels
    };
    let mut out = values.clone();
    let px = raster.width as usize * raster.height as usize;
    for p in 0..px {
        let base = p * channels;
        for c in 0..colour {
            let v = values[base + c];
            out[base + c] = match signal {
                HdrSignal::Pq { .. } => pq_to_nits(v) / SDR_REFERENCE_NITS,
                HdrSignal::Hlg { .. } => {
                    // Scene linear 0..1 where 1.0 is nominal HLG peak; BT.2408 places
                    // graphics white at 0.75 of the HLG signal range, i.e. scene 0.26.
                    hlg_to_scene_linear(v) / 0.264_9
                }
                _ => v,
            };
        }
    }
    Ok(Raster {
        samples: Samples::F32(out),
        source_precision: SamplePrecision::Float32,
        color: ColorInfo {
            linear: true,
            ..raster.color.clone()
        },
        ..raster.clone()
    })
}

/// The one display pipeline: any raster in, tagged 8-bit sRGB out.
pub fn to_display_srgb8(
    store: &ProfileStore,
    raster: &Raster,
    settings: &ColorSettings,
) -> DoResult<DisplayOutcome> {
    let srgb = store.builtin(BuiltinProfile::Srgb)?;
    let (source, interpretation, mut warnings) = resolve_source(store, raster, settings)?;

    // --- HDR ------------------------------------------------------------------------
    let signal = detect_hdr(raster.color.cicp, raster.color.icc.as_deref());
    if let HdrSignal::Unrecognised { note } = &signal {
        warnings.push(note.clone());
    }
    if signal.is_hdr() {
        let linear = linearise_hdr(raster, &signal)?;
        let (operator, target) = match &settings.hdr {
            HdrPolicy::ToneMap {
                operator,
                target_nits,
            } => (*operator, *target_nits),
            HdrPolicy::PreserveOrFail => (ToneMapOperator::Clip, DEFAULT_PREVIEW_PEAK_NITS),
        };
        let (mapped, report) = tone_map_linear(&linear, operator, target)?;
        warnings.push(format!(
            "SDR rendering of an HDR source: {}",
            report.summary
        ));
        if matches!(settings.hdr, HdrPolicy::PreserveOrFail) {
            warnings.push(format!(
                "no tone-mapping operator is selected, so the preview clips at {DEFAULT_PREVIEW_PEAK_NITS:.0} nits (ITU-R BT.2408 graphics white); this preview is not reference HDR mastering"
            ));
        }
        // Primaries: HDR sources in this build are Rec.2020-primaries. The linear buffer is
        // in Rec.2020 linear light, so convert through a linear Rec.2020 working space.
        let rec2020_linear = linear_variant_of(store, BuiltinProfile::Rec2020)?;
        let (display, _) = convert_to_precision(
            &mapped,
            &rec2020_linear,
            &srgb,
            ConvertRequest {
                intent: RenderingIntent::RelativeColorimetric,
                black_point_compensation: false,
                high_precision: true,
            },
            SampleFormat::U8,
        )?;
        return Ok(DisplayOutcome {
            raster: tag_srgb(display, &srgb),
            sdr_rendering_of_hdr: true,
            passthrough: false,
            interpretation: format!("{interpretation} (HDR: {signal:?})"),
            warnings,
        });
    }

    // --- SDR passthrough ------------------------------------------------------------
    if is_already_display_srgb(raster, &source, &srgb) {
        let before = raster.samples.clone();
        let out = tag_srgb(raster.clone(), &srgb);
        debug_assert_eq!(out.samples, before, "passthrough must not touch samples");
        return Ok(DisplayOutcome {
            raster: out,
            sdr_rendering_of_hdr: false,
            passthrough: true,
            interpretation: format!(
                "{interpretation} (already sRGB 8-bit: samples passed through)"
            ),
            warnings,
        });
    }

    // --- SDR conversion -------------------------------------------------------------
    // Display rendering always uses relative colorimetric with black point compensation:
    // it is the intent that keeps neutrals neutral and does not depend on the source's
    // perceptual table (which generated matrix-shaper profiles do not have).
    let (display, _) = convert_to_precision(
        raster,
        &source,
        &srgb,
        ConvertRequest {
            intent: RenderingIntent::RelativeColorimetric,
            black_point_compensation: true,
            high_precision: true,
        },
        SampleFormat::U8,
    )?;
    Ok(DisplayOutcome {
        raster: tag_srgb(display, &srgb),
        sdr_rendering_of_hdr: false,
        passthrough: false,
        interpretation,
        warnings,
    })
}

/// A linear-TRC variant of a built-in's primaries, for linear-light work.
pub fn linear_variant_of(store: &ProfileStore, p: BuiltinProfile) -> DoResult<Arc<LoadedProfile>> {
    match p {
        BuiltinProfile::Srgb | BuiltinProfile::SrgbLinear => {
            store.builtin(BuiltinProfile::SrgbLinear)
        }
        other => {
            // Build a linear-TRC profile with the same primaries by reading the colorants
            // out of the generated profile and rebuilding it with a gamma-1.0 curve.
            let base = store.builtin(other)?;
            let profile = base.open()?;
            let wp = match profile.read_tag(lcms2::TagSignature::MediaWhitePointTag) {
                lcms2::Tag::CIEXYZ(xyz) => *xyz,
                _ => *lcms2::CIEXYZ::d50(),
            };
            let r = xyz_colorant(&profile, lcms2::TagSignature::RedColorantTag)?;
            let g = xyz_colorant(&profile, lcms2::TagSignature::GreenColorantTag)?;
            let b = xyz_colorant(&profile, lcms2::TagSignature::BlueColorantTag)?;
            let linear = lcms2::ToneCurve::new(1.0);
            let curves = [&linear, &linear, &linear];
            let mut built = lcms2::Profile::new_rgb(
                &xyz_to_xyy(&wp),
                &lcms2::CIExyYTRIPLE {
                    Red: xyz_to_xyy(&r),
                    Green: xyz_to_xyy(&g),
                    Blue: xyz_to_xyy(&b),
                },
                &curves,
            )
            .map_err(|e| crate::cms_err("build a linear variant profile", e))?;
            let label = format!(
                "{} (linear TRC variant)",
                crate::profiles::builtin_label(other)
            );
            let mut mlu = lcms2::MLU::new(1);
            mlu.set_text_ascii(&label, lcms2::Locale::none());
            built.write_tag(
                lcms2::TagSignature::ProfileDescriptionTag,
                lcms2::Tag::MLU(&mlu),
            );
            let icc = built
                .icc()
                .map_err(|e| crate::cms_err("serialise a linear variant profile", e))?;
            let summary = crate::profiles::summarize_icc(&icc);
            Ok(Arc::new(LoadedProfile { icc, summary }))
        }
    }
}

fn xyz_colorant(profile: &lcms2::Profile, sig: lcms2::TagSignature) -> DoResult<lcms2::CIEXYZ> {
    match profile.read_tag(sig) {
        lcms2::Tag::CIEXYZ(xyz) => Ok(*xyz),
        _ => Err(DoError::new(
            ErrorCode::UnsupportedVariant,
            "this profile has no matrix colorants, so a linear variant cannot be derived",
        )),
    }
}

fn xyz_to_xyy(xyz: &lcms2::CIEXYZ) -> lcms2::CIExyY {
    let sum = xyz.X + xyz.Y + xyz.Z;
    if sum <= 0.0 {
        return lcms2::CIExyY {
            x: 0.0,
            y: 0.0,
            Y: 0.0,
        };
    }
    lcms2::CIExyY {
        x: xyz.X / sum,
        y: xyz.Y / sum,
        Y: xyz.Y,
    }
}

/// Convenience for callers that need an RGBA8 buffer regardless of the source's alpha.
pub fn ensure_rgba8(raster: &Raster) -> DoResult<Raster> {
    if raster.samples.format() != SampleFormat::U8 {
        return Err(DoError::internal("ensure_rgba8 expects an 8-bit buffer"));
    }
    let Samples::U8(v) = &raster.samples else {
        return Err(DoError::internal("ensure_rgba8 expects an 8-bit buffer"));
    };
    if raster.channels == 4 {
        return Ok(raster.clone());
    }
    let px = raster.width as usize * raster.height as usize;
    let cin = raster.channels as usize;
    let mut out = Vec::with_capacity(px * 4);
    for p in 0..px {
        let base = p * cin;
        match cin {
            1 => {
                out.extend_from_slice(&[v[base], v[base], v[base], 255]);
            }
            2 => {
                out.extend_from_slice(&[v[base], v[base], v[base], v[base + 1]]);
            }
            3 => {
                out.extend_from_slice(&[v[base], v[base + 1], v[base + 2], 255]);
            }
            n => {
                return Err(DoError::internal(format!(
                    "cannot widen {n} channels to RGBA"
                )))
            }
        }
    }
    Raster::new(
        raster.width,
        raster.height,
        4,
        PixelModel::Rgba,
        if raster.has_alpha() {
            raster.alpha
        } else {
            AlphaMode::Straight
        },
        SamplePrecision::Int8,
        Samples::U8(out),
        raster.color.clone(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::color::Cicp;

    fn rgb8(w: u32, h: u32, samples: Vec<u8>, icc: Option<Vec<u8>>) -> Raster {
        let mut r = Raster::new(
            w,
            h,
            3,
            PixelModel::Rgb,
            AlphaMode::None,
            SamplePrecision::Int8,
            Samples::U8(samples),
            ColorInfo::default(),
        )
        .unwrap();
        r.color.icc = icc;
        r
    }

    #[test]
    fn srgb_tagged_source_is_byte_identical() {
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let samples: Vec<u8> = (0..48u8).collect();
        let src = rgb8(4, 4, samples.clone(), Some(srgb.icc.clone()));
        let out = to_display_srgb8(&store, &src, &ColorSettings::default()).unwrap();
        assert!(out.passthrough, "must not build a transform");
        assert_eq!(out.raster.samples, Samples::U8(samples));
        assert_eq!(out.raster.color.icc.as_ref(), Some(&srgb.icc));
        assert!(!out.sdr_rendering_of_hdr);
    }

    #[test]
    fn untagged_assume_srgb_is_also_byte_identical() {
        let store = ProfileStore::new();
        let samples: Vec<u8> = (0..12u8).collect();
        let src = rgb8(2, 2, samples.clone(), None);
        let out = to_display_srgb8(&store, &src, &ColorSettings::default()).unwrap();
        assert!(out.passthrough);
        assert_eq!(out.raster.samples, Samples::U8(samples));
    }

    #[test]
    fn srgb_signalled_without_icc_is_byte_identical() {
        let store = ProfileStore::new();
        let samples: Vec<u8> = vec![9, 8, 7, 200, 100, 50];
        let mut src = rgb8(2, 1, samples.clone(), None);
        src.color.cicp = Some(Cicp {
            primaries: 1,
            transfer: 13,
            matrix: 0,
            full_range: true,
        });
        let out = to_display_srgb8(&store, &src, &ColorSettings::default()).unwrap();
        assert!(out.passthrough);
        assert_eq!(out.raster.samples, Samples::U8(samples));
    }

    #[test]
    fn p3_tagged_source_is_transformed_not_passed_through() {
        let store = ProfileStore::new();
        let p3 = store.builtin(BuiltinProfile::DisplayP3).unwrap();
        let src = rgb8(1, 1, vec![255, 0, 0], Some(p3.icc.clone()));
        let out = to_display_srgb8(&store, &src, &ColorSettings::default()).unwrap();
        assert!(!out.passthrough);
        let Samples::U8(v) = &out.raster.samples else {
            panic!()
        };
        assert_eq!(v[0], 255);
        assert!(v[1] <= 3 && v[2] <= 3, "P3 red clips in sRGB: {v:?}");
    }

    #[test]
    fn sixteen_bit_source_is_managed_then_quantised_once() {
        let store = ProfileStore::new();
        let p3 = store.builtin(BuiltinProfile::DisplayP3).unwrap();
        let mut src = Raster::new(
            2,
            1,
            3,
            PixelModel::Rgb,
            AlphaMode::None,
            SamplePrecision::Int16,
            Samples::U16(vec![65535, 0, 0, 32768, 32768, 32768]),
            ColorInfo::default(),
        )
        .unwrap();
        src.color.icc = Some(p3.icc.clone());
        let out = to_display_srgb8(&store, &src, &ColorSettings::default()).unwrap();
        assert_eq!(out.raster.samples.format(), SampleFormat::U8);
        assert_eq!(out.raster.channels, 3);
        let Samples::U8(v) = &out.raster.samples else {
            panic!()
        };
        assert_eq!(v[0], 255);
        // Neutral survives with BPC on (both profiles have a zero black point).
        for c in 0..3 {
            assert!((v[3 + c] as i32 - 128).abs() <= 2, "{v:?}");
        }
    }

    #[test]
    fn malformed_profile_policy_is_honoured() {
        let store = ProfileStore::new();
        let src = rgb8(1, 1, vec![1, 2, 3], Some(b"not an icc profile".to_vec()));
        // Default policy: treat as untagged (assume sRGB) and warn.
        let out = to_display_srgb8(&store, &src, &ColorSettings::default()).unwrap();
        assert!(out.passthrough);
        assert!(
            out.warnings
                .iter()
                .any(|w| w.contains("could not be parsed")),
            "{:?}",
            out.warnings
        );
        // Fail policy: an error naming the problem.
        let settings = ColorSettings {
            malformed_profile: MalformedProfilePolicy::Fail,
            ..Default::default()
        };
        let e = to_display_srgb8(&store, &src, &settings).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedVariant);
        assert!(e.suggestion.is_some());
    }

    #[test]
    fn untagged_cmyk_requires_a_profile_and_says_why() {
        let store = ProfileStore::new();
        let src = Raster::new(
            1,
            1,
            4,
            PixelModel::Cmyk,
            AlphaMode::None,
            SamplePrecision::Int8,
            Samples::U8(vec![0, 0, 0, 255]),
            ColorInfo::default(),
        )
        .unwrap();
        let e = to_display_srgb8(&store, &src, &ColorSettings::default()).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.detail.unwrap().contains("redistribution"));
    }

    #[test]
    fn gray_source_becomes_neutral_rgb() {
        let store = ProfileStore::new();
        let g = store.builtin(BuiltinProfile::Gray22).unwrap();
        let mut src = Raster::new(
            3,
            1,
            1,
            PixelModel::Gray,
            AlphaMode::None,
            SamplePrecision::Int8,
            Samples::U8(vec![0, 128, 255]),
            ColorInfo::default(),
        )
        .unwrap();
        src.color.icc = Some(g.icc.clone());
        let out = to_display_srgb8(&store, &src, &ColorSettings::default()).unwrap();
        assert_eq!(out.raster.channels, 3);
        let Samples::U8(v) = &out.raster.samples else {
            panic!()
        };
        assert_eq!(v[0], 0);
        assert_eq!(v[8], 255);
        assert_eq!(v[3], v[4]);
        assert_eq!(v[4], v[5]);
    }

    #[test]
    fn hdr_pq_source_is_tone_mapped_and_labelled() {
        let store = ProfileStore::new();
        let mut src = Raster::new(
            2,
            1,
            3,
            PixelModel::Rgb,
            AlphaMode::None,
            SamplePrecision::Int16,
            // PQ code values: ~0.508 is 100 nits, 1.0 is 10000 nits.
            Samples::U16(vec![33290, 33290, 33290, 65535, 65535, 65535]),
            ColorInfo::default(),
        )
        .unwrap();
        src.color.cicp = Some(Cicp {
            primaries: 9,
            transfer: 16,
            matrix: 0,
            full_range: true,
        });
        let out = to_display_srgb8(&store, &src, &ColorSettings::default()).unwrap();
        assert!(out.sdr_rendering_of_hdr);
        assert!(!out.passthrough);
        assert!(
            out.warnings.iter().any(|w| w.contains("SDR rendering")),
            "{:?}",
            out.warnings
        );
        assert!(
            out.warnings
                .iter()
                .any(|w| w.contains("not reference HDR mastering")),
            "{:?}",
            out.warnings
        );
        let Samples::U8(v) = &out.raster.samples else {
            panic!()
        };
        assert!(v[3] > v[0], "10000 nits must be brighter than 100 nits");
        assert_eq!(v[3], 255, "the peak clips at the chosen target");
    }

    #[test]
    fn hdr_with_an_explicit_operator_uses_it() {
        let store = ProfileStore::new();
        let mut src = Raster::new(
            1,
            1,
            3,
            PixelModel::Rgb,
            AlphaMode::None,
            SamplePrecision::Int16,
            Samples::U16(vec![65535, 65535, 65535]),
            ColorInfo::default(),
        )
        .unwrap();
        src.color.cicp = Some(Cicp {
            primaries: 9,
            transfer: 18,
            matrix: 0,
            full_range: true,
        });
        let settings = ColorSettings {
            hdr: HdrPolicy::ToneMap {
                operator: ToneMapOperator::ReinhardLuminance,
                target_nits: 1000.0,
            },
            ..Default::default()
        };
        let out = to_display_srgb8(&store, &src, &settings).unwrap();
        assert!(out.sdr_rendering_of_hdr);
        assert!(
            out.warnings.iter().any(|w| w.contains("Reinhard")),
            "{:?}",
            out.warnings
        );
    }

    #[test]
    fn alpha_survives_the_display_pipeline() {
        let store = ProfileStore::new();
        let p3 = store.builtin(BuiltinProfile::DisplayP3).unwrap();
        let mut src = Raster::new(
            2,
            1,
            4,
            PixelModel::Rgba,
            AlphaMode::Straight,
            SamplePrecision::Int8,
            Samples::U8(vec![255, 0, 0, 17, 0, 255, 0, 200]),
            ColorInfo::default(),
        )
        .unwrap();
        src.color.icc = Some(p3.icc.clone());
        let out = to_display_srgb8(&store, &src, &ColorSettings::default()).unwrap();
        let Samples::U8(v) = &out.raster.samples else {
            panic!()
        };
        assert_eq!(v[3], 17);
        assert_eq!(v[7], 200);
    }

    #[test]
    fn ensure_rgba8_widens_every_channel_count() {
        let base = ColorInfo::default();
        for (channels, model, input, want) in [
            (1u8, PixelModel::Gray, vec![7u8], vec![7u8, 7, 7, 255]),
            (2, PixelModel::GrayAlpha, vec![7, 9], vec![7, 7, 7, 9]),
            (3, PixelModel::Rgb, vec![1, 2, 3], vec![1, 2, 3, 255]),
            (4, PixelModel::Rgba, vec![1, 2, 3, 4], vec![1, 2, 3, 4]),
        ] {
            let r = Raster::new(
                1,
                1,
                channels,
                model,
                if channels == 2 || channels == 4 {
                    AlphaMode::Straight
                } else {
                    AlphaMode::None
                },
                SamplePrecision::Int8,
                Samples::U8(input),
                base.clone(),
            )
            .unwrap();
            let out = ensure_rgba8(&r).unwrap();
            assert_eq!(out.samples, Samples::U8(want), "{channels} channels");
            assert_eq!(out.channels, 4);
        }
    }

    #[test]
    fn linear_variant_of_a_wide_gamut_profile_has_gamma_one() {
        let store = ProfileStore::new();
        let lin = linear_variant_of(&store, BuiltinProfile::Rec2020).unwrap();
        let profile = lin.open().unwrap();
        let lcms2::Tag::ToneCurve(curve) = profile.read_tag(lcms2::TagSignature::RedTRCTag) else {
            panic!("no red TRC")
        };
        let g = curve.estimated_gamma(0.01).expect("estimable");
        assert!((g - 1.0).abs() < 0.01, "gamma {g}");
    }
}
