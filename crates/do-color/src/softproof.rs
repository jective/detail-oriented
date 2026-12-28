//! Soft proofing — a **preview** operation.
//!
//! Soft proofing simulates how an image will look when reproduced on a specific output
//! device (usually a press profile) while still displaying on the monitor. It is built with
//! `cmsCreateProofingTransform`:
//!
//! * source profile → **display** profile (always the built-in sRGB, so the result flows
//!   through the one display pipeline),
//! * proofing profile = the user's press/paper profile,
//! * `cmsFLAGS_SOFTPROOFING` makes the transform round-trip through the proof profile,
//! * `cmsFLAGS_GAMUTCHECK` replaces out-of-gamut colours with the alarm colour set by
//!   `cmsSetAlarmCodes`.
//!
//! Paper-white and black-ink simulation are the ICC-standard interpretation of
//! **absolute colorimetric**: with absolute intent the proof's media white and black are
//! reproduced literally, so the preview looks flatter and warmer, exactly as print does.
//! Relative colorimetric normalises them away. That is why `simulate_paper`/`simulate_ink`
//! select the proofing intent rather than adding a separate stage.
//!
//! Documented limitations (also in `docs/user/color-and-hdr.md`):
//!
//! * The result is only as good as the proof profile and the monitor's calibration.
//! * Gamut warnings mark colours the *proof* profile cannot reproduce with the chosen
//!   intent; they do not mark colours outside the display's gamut.
//! * Soft proofing never converts the exported file to CMYK. CMYK export is a separate,
//!   explicit action, allowed only for validated destinations.

use crate::cms_err;
use crate::profiles::{LoadedProfile, ProfileStore};
use do_raster::{ColorInfo, Raster, Samples};
use do_types::capability::{PixelModel, SamplePrecision};
use do_types::color::{BuiltinProfile, RenderingIntent, SoftProof};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::preview::SampleFormat;
use lcms2::{Flags, PixelFormat, ThreadContext, Transform};

/// Result of a soft-proof render.
#[derive(Debug, Clone)]
pub struct SoftProofOutcome {
    /// Display-referred sRGB 8-bit buffer.
    pub raster: Raster,
    /// Proof profile description, for the UI label.
    pub proof_description: String,
    /// Intent actually used for the proof stage.
    pub proof_intent: RenderingIntent,
    /// Limitations to display next to the proof view.
    pub notes: Vec<String>,
}

fn source_pixel_format(space: &str, fmt: SampleFormat) -> DoResult<PixelFormat> {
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
        (s, f) => {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!("soft proofing does not handle {s:?} at {f:?} precision"),
            ))
        }
    })
}

/// Build and run a soft-proof transform, producing a display-referred sRGB 8-bit buffer.
///
/// Alpha is split off and re-interleaved unchanged, as in every other transform here.
pub fn soft_proof_to_display(
    store: &ProfileStore,
    raster: &Raster,
    source: &LoadedProfile,
    config: &SoftProof,
) -> DoResult<SoftProofOutcome> {
    let srgb = store.builtin(BuiltinProfile::Srgb)?;
    let proof = match &config.proof_profile {
        do_types::color::ProfileRef::Builtin { profile } => store.builtin(*profile)?,
        do_types::color::ProfileRef::UserFile { handle, .. } => {
            store.by_handle(handle).ok_or_else(|| {
                DoError::new(
                    ErrorCode::InvalidPersistedData,
                    "the proof profile is no longer registered",
                )
                .with_detail(handle.clone())
            })?
        }
        do_types::color::ProfileRef::Embedded => {
            return Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                "the proof profile cannot be \"embedded\"; choose an output profile",
            ))
        }
    };

    let src_space = source.space().ok_or_else(|| {
        DoError::new(
            ErrorCode::UnsupportedVariant,
            "the source profile has no readable colour space",
        )
    })?;
    let expected = source.channels()?;
    let colour_channels = if raster.has_alpha() {
        raster.channels - 1
    } else {
        raster.channels
    };
    if colour_channels != expected {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            format!("the source profile expects {expected} channels but the image has {colour_channels}"),
        ));
    }

    // Paper/ink simulation is the absolute-colorimetric interpretation of the proof.
    let proof_intent = if config.simulate_paper || config.simulate_ink {
        RenderingIntent::AbsoluteColorimetric
    } else {
        RenderingIntent::RelativeColorimetric
    };

    let mut flags = Flags::SOFT_PROOFING | Flags::HIGHRES_PRECALC;
    if config.gamut_warning {
        flags = flags | Flags::GAMUT_CHECK;
    }
    if !config.simulate_paper && !config.simulate_ink {
        flags = flags | Flags::BLACKPOINT_COMPENSATION;
    }

    // Alarm codes are process-wide in the global context, so soft proofing runs in its own
    // `ThreadContext`: the gamut-warning colour then cannot leak into other transforms.
    let mut ctx = ThreadContext::new();
    if config.gamut_warning {
        // Alarm codes are 16-bit per channel in the *display* space (MAXCHANNELS = 16).
        let mut codes = [0u16; 16];
        for (i, c) in config.gamut_warning_rgb.iter().enumerate() {
            codes[i] = (*c as u16) * 257;
        }
        ctx.set_alarm_codes(codes);
    }

    let open = |p: &LoadedProfile| -> DoResult<lcms2::Profile<ThreadContext>> {
        lcms2::Profile::new_icc_context(&ctx, &p.icc).map_err(|e| {
            DoError::new(
                ErrorCode::UnsupportedVariant,
                "an ICC profile in the soft-proof chain could not be opened",
            )
            .with_detail(format!("{e:?}"))
        })
    };
    let src_profile = open(source)?;
    let display_profile = open(&srgb)?;
    let proof_profile = open(&proof)?;

    let fmt = raster.samples.format();
    let transform: Transform<u8, u8, ThreadContext> = Transform::new_proofing_context(
        &ctx,
        &src_profile,
        source_pixel_format(src_space, fmt)?,
        &display_profile,
        PixelFormat::RGB_8,
        &proof_profile,
        crate::convert::intent_of(config.intent),
        crate::convert::intent_of(proof_intent),
        flags,
    )
    .map_err(|e| cms_err("build the soft-proof transform", e))?;

    // Split alpha: soft proofing must not colour-manage it.
    let bps = raster.samples.bytes_per_sample();
    let px = raster.width as usize * raster.height as usize;
    let all = raster.samples.as_bytes();
    let cin = colour_channels as usize;
    let stride = raster.channels as usize * bps;
    let mut colour_in = Vec::with_capacity(px * cin * bps);
    let mut alpha8: Vec<u8> = Vec::with_capacity(px);
    for p in 0..px {
        let base = p * stride;
        colour_in.extend_from_slice(&all[base..base + cin * bps]);
        if raster.has_alpha() {
            let a = match &raster.samples {
                Samples::U8(v) => v[p * raster.channels as usize + cin],
                Samples::U16(v) => {
                    ((v[p * raster.channels as usize + cin] as u32 * 255 + 32767) / 65535) as u8
                }
                Samples::F32(v) => {
                    (v[p * raster.channels as usize + cin].clamp(0.0, 1.0) * 255.0).round() as u8
                }
            };
            alpha8.push(a);
        }
    }

    let mut rgb = vec![0u8; px * 3];
    transform.transform_pixels(&colour_in, &mut rgb);

    let (channels, model, samples) = if raster.has_alpha() {
        let mut out = Vec::with_capacity(px * 4);
        for p in 0..px {
            out.extend_from_slice(&rgb[p * 3..p * 3 + 3]);
            out.push(alpha8[p]);
        }
        (4u8, PixelModel::Rgba, Samples::U8(out))
    } else {
        (3u8, PixelModel::Rgb, Samples::U8(rgb))
    };

    let mut notes = vec![
        "Soft proofing is a preview aid: it does not convert the exported file to the proof profile.".to_string(),
        "Accuracy depends on the proof profile and on display calibration; the OS/webview applies the monitor transform.".to_string(),
    ];
    if config.gamut_warning {
        notes.push(format!(
            "Out-of-gamut colours are painted rgb({}, {}, {}); they are colours the proof profile cannot reproduce with the {:?} intent, not colours outside the display's gamut.",
            config.gamut_warning_rgb[0],
            config.gamut_warning_rgb[1],
            config.gamut_warning_rgb[2],
            config.intent
        ));
    }
    if config.simulate_paper || config.simulate_ink {
        notes.push(
            "Paper/ink simulation uses the ICC absolute-colorimetric interpretation of the proof profile, so media white and black are reproduced literally and the preview looks flatter than the unproofed image."
                .to_string(),
        );
    }

    Ok(SoftProofOutcome {
        raster: Raster::new(
            raster.width,
            raster.height,
            channels,
            model,
            raster.alpha,
            SamplePrecision::Int8,
            samples,
            ColorInfo {
                icc: Some(srgb.icc.clone()),
                cicp: crate::cicp::cicp_for_profile(BuiltinProfile::Srgb),
                linear: false,
                hdr_peak_nits: None,
            },
        )?,
        proof_description: proof
            .summary
            .description
            .clone()
            .unwrap_or_else(|| "no description".to_string()),
        proof_intent,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::color::ProfileRef;
    use do_types::inspect::AlphaMode;

    fn proof_config(profile: BuiltinProfile, gamut: bool, paper: bool) -> SoftProof {
        SoftProof {
            proof_profile: ProfileRef::Builtin { profile },
            intent: RenderingIntent::RelativeColorimetric,
            simulate_paper: paper,
            simulate_ink: paper,
            gamut_warning: gamut,
            gamut_warning_rgb: [255, 0, 255],
        }
    }

    fn srgb_raster(store: &ProfileStore, samples: Vec<u8>, channels: u8) -> Raster {
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let px = (samples.len() / channels as usize) as u32;
        let mut r = Raster::new(
            px,
            1,
            channels,
            if channels == 4 {
                PixelModel::Rgba
            } else {
                PixelModel::Rgb
            },
            if channels == 4 {
                AlphaMode::Straight
            } else {
                AlphaMode::None
            },
            SamplePrecision::Int8,
            Samples::U8(samples),
            ColorInfo::default(),
        )
        .unwrap();
        r.color.icc = Some(srgb.icc.clone());
        r
    }

    #[test]
    fn proofing_to_a_narrower_space_changes_saturated_colours() {
        // Proof sRGB against Gray 2.2: everything must come back neutral, which proves the
        // proof profile really is in the chain.
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let src = srgb_raster(&store, vec![255, 0, 0, 0, 255, 0], 3);
        let out = soft_proof_to_display(
            &store,
            &src,
            &srgb,
            &proof_config(BuiltinProfile::Gray22, false, false),
        )
        .unwrap();
        let Samples::U8(v) = &out.raster.samples else {
            panic!()
        };
        for p in 0..2 {
            let (r, g, b) = (v[p * 3], v[p * 3 + 1], v[p * 3 + 2]);
            assert!(
                (r as i32 - g as i32).abs() <= 2 && (g as i32 - b as i32).abs() <= 2,
                "proofing through a gray profile must desaturate: pixel {p} = {r},{g},{b}"
            );
        }
        assert!(out.notes.iter().any(|n| n.contains("preview aid")));
        assert_eq!(out.proof_intent, RenderingIntent::RelativeColorimetric);
    }

    #[test]
    fn gamut_warning_paints_out_of_gamut_pixels_with_the_alarm_colour() {
        let store = ProfileStore::new();
        let p3 = store.builtin(BuiltinProfile::DisplayP3).unwrap();
        // A P3 source proofed against sRGB: P3 red is outside sRGB, mid grey is inside.
        let mut src = srgb_raster(&store, vec![255, 0, 0, 128, 128, 128], 3);
        src.color.icc = Some(p3.icc.clone());
        let out = soft_proof_to_display(
            &store,
            &src,
            &p3,
            &proof_config(BuiltinProfile::Srgb, true, false),
        )
        .unwrap();
        let Samples::U8(v) = &out.raster.samples else {
            panic!()
        };
        assert_eq!(&v[0..3], &[255, 0, 255], "P3 red is flagged out of gamut");
        assert_ne!(
            &v[3..6],
            &[255, 0, 255],
            "mid grey is in gamut: {:?}",
            &v[3..6]
        );
        assert!(out.notes.iter().any(|n| n.contains("Out-of-gamut")));
    }

    #[test]
    fn paper_simulation_selects_absolute_intent_and_says_so() {
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let src = srgb_raster(&store, vec![255, 255, 255], 3);
        let relative = soft_proof_to_display(
            &store,
            &src,
            &srgb,
            &proof_config(BuiltinProfile::ClayRgb1998, false, false),
        )
        .unwrap();
        let absolute = soft_proof_to_display(
            &store,
            &src,
            &srgb,
            &proof_config(BuiltinProfile::ClayRgb1998, false, true),
        )
        .unwrap();
        assert_eq!(relative.proof_intent, RenderingIntent::RelativeColorimetric);
        assert_eq!(absolute.proof_intent, RenderingIntent::AbsoluteColorimetric);
        assert!(absolute
            .notes
            .iter()
            .any(|n| n.contains("absolute-colorimetric")));
    }

    #[test]
    fn alpha_survives_soft_proofing() {
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let src = srgb_raster(&store, vec![10, 20, 30, 44, 200, 100, 50, 199], 4);
        let out = soft_proof_to_display(
            &store,
            &src,
            &srgb,
            &proof_config(BuiltinProfile::ClayRgb1998, false, false),
        )
        .unwrap();
        assert_eq!(out.raster.channels, 4);
        let Samples::U8(v) = &out.raster.samples else {
            panic!()
        };
        assert_eq!(v[3], 44);
        assert_eq!(v[7], 199);
    }

    #[test]
    fn output_is_always_tagged_srgb_eight_bit() {
        let store = ProfileStore::new();
        let srgb = store.builtin(BuiltinProfile::Srgb).unwrap();
        let src = srgb_raster(&store, vec![1, 2, 3], 3);
        let out = soft_proof_to_display(
            &store,
            &src,
            &srgb,
            &proof_config(BuiltinProfile::Rec2020, false, false),
        )
        .unwrap();
        assert_eq!(out.raster.samples.format(), SampleFormat::U8);
        assert_eq!(out.raster.color.icc.as_ref(), Some(&srgb.icc));
    }
}
