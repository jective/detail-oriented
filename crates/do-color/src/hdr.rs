//! HDR detection and tone mapping.
//!
//! # Detection
//!
//! HDR is detected from **signalling**, never guessed from bit depth alone:
//!
//! 1. A CICP triple with transfer characteristics 16 (SMPTE ST 2084, "PQ") or 18
//!    (ARIB STD-B67, "HLG").
//! 2. An ICC v4.4 `cicp` tag (`cmsSigCicpTag`) carrying the same code points — this is the
//!    only *structural* way an ICC profile states PQ/HLG, because ICC parametric curve
//!    types 0–4 cannot express either transfer function.
//! 3. A tone-curve **shape match**: an HDR ICC profile stores PQ/HLG as a tabulated curve,
//!    so the red TRC is sampled at nine points and compared with the PQ and HLG reference
//!    curves. Only a match within `CURVE_SHAPE_TOLERANCE` is reported.
//! 4. Anything else is SDR. A curve that matches neither reference and whose estimated
//!    gamma is outside 0.9-3.5 is reported as "transfer function not recognised" — a
//!    warning, never an HDR claim.
//!
//! # Tone mapping
//!
//! Tone mapping happens in **linear light**, on f32 samples, and only through an explicit
//! [`do_types::color::HdrPolicy::ToneMap`] request.
//!
//! * [`ToneMapOperator::Clip`] — linearise, divide by `target_nits / SDR_REFERENCE_NITS`,
//!   clamp to `0..1`. Nothing is compressed; highlights above the target are lost. This is
//!   the honest "no operator" choice.
//! * [`ToneMapOperator::ReinhardLuminance`] — extended Reinhard applied to *luminance*
//!   (Rec.709 weights) with the chromaticity preserved by scaling RGB by the luminance
//!   ratio: `L' = L (1 + L/Lw²) / (1 + L)` where `Lw = target_nits / SDR_REFERENCE_NITS`
//!   is the white point of the scene in SDR-reference units. `Lw = 1` degenerates to the
//!   classic `L/(1+L)` curve. A single scale is applied to all three channels, so
//!   chromaticity is preserved and highlights desaturate less than under a per-channel
//!   operator. Limitation: because only *luminance* is guaranteed to land in `0..1`, an
//!   individual channel of a saturated colour can still exceed 1 and is then clipped
//!   (tested in `reinhard_still_clips_saturated_out_of_range_channels`).
//!
//! `target_nits` is documented as the **scene peak luminance to be mapped to SDR
//! reference white**: 203 nits is the ITU-R BT.2408 reference for HLG/PQ graphics white,
//! and the SDR output is nominally 100 nits (`SDR_REFERENCE_NITS`). A rendering produced
//! this way is labelled an SDR rendering of an HDR source; it is not reference HDR
//! mastering and never claims to be.

use do_raster::{ColorInfo, Raster, Samples};
use do_types::color::{Cicp, ToneMapOperator};
use do_types::error::DoResult;
use lcms2::{Profile, Tag, TagSignature};

/// Nominal SDR reference white in nits (ITU-R BT.1886 / sRGB reference viewing).
pub const SDR_REFERENCE_NITS: f32 = 100.0;

/// What kind of HDR signalling, if any, a source carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HdrSignal {
    /// No HDR signalling found.
    None,
    /// SMPTE ST 2084 (PQ).
    Pq {
        /// Where the signal came from ("CICP", "ICC cicp tag").
        source: &'static str,
    },
    /// ARIB STD-B67 (HLG).
    Hlg {
        /// Where the signal came from.
        source: &'static str,
    },
    /// The transfer function could not be identified; the caller must decide.
    Unrecognised {
        /// Explanation for the item warning list.
        note: String,
    },
}

impl HdrSignal {
    /// True for PQ or HLG.
    pub fn is_hdr(&self) -> bool {
        matches!(self, HdrSignal::Pq { .. } | HdrSignal::Hlg { .. })
    }
}

/// Read the ICC v4.4 `cicp` tag if present.
pub fn cicp_from_icc(icc: &[u8]) -> Option<Cicp> {
    let profile = Profile::new_icc(icc).ok()?;
    if !profile.has_tag(TagSignature::CicpTag) {
        return None;
    }
    match profile.read_tag(TagSignature::CicpTag) {
        Tag::VideoSignal(v) => Some(Cicp {
            primaries: v.ColourPrimaries,
            transfer: v.TransferCharacteristics,
            matrix: v.MatrixCoefficients,
            full_range: v.VideoFullRangeFlag != 0,
        }),
        _ => None,
    }
}

/// Detect HDR signalling from the file's CICP and/or its embedded ICC profile.
pub fn detect_hdr(cicp: Option<Cicp>, icc: Option<&[u8]>) -> HdrSignal {
    if let Some(c) = cicp {
        match c.transfer {
            crate::cicp::transfer::PQ => return HdrSignal::Pq { source: "CICP" },
            crate::cicp::transfer::HLG => return HdrSignal::Hlg { source: "CICP" },
            _ => {}
        }
    }
    if let Some(bytes) = icc {
        if let Some(c) = cicp_from_icc(bytes) {
            match c.transfer {
                crate::cicp::transfer::PQ => {
                    return HdrSignal::Pq {
                        source: "ICC cicp tag",
                    }
                }
                crate::cicp::transfer::HLG => {
                    return HdrSignal::Hlg {
                        source: "ICC cicp tag",
                    }
                }
                _ => return HdrSignal::None,
            }
        }
        // No structural statement. ICC parametric curve types 0-4 cannot express PQ or
        // HLG, so an HDR ICC profile stores them as a *tabulated* curve. Match the curve's
        // shape against the two reference transfer functions; only a close match is
        // reported, and a curve matching neither is reported as SDR (no HDR claim).
        if let Ok(profile) = Profile::new_icc(bytes) {
            if let Tag::ToneCurve(curve) = profile.read_tag(TagSignature::RedTRCTag) {
                let mut pq_err = 0.0f32;
                let mut hlg_err = 0.0f32;
                for i in 1..10 {
                    let v = i as f32 / 10.0;
                    let got: f32 = curve.eval(v);
                    pq_err = pq_err.max((got - pq_to_nits(v) / 10_000.0).abs());
                    hlg_err = hlg_err.max((got - hlg_to_scene_linear(v)).abs());
                }
                if pq_err < CURVE_SHAPE_TOLERANCE {
                    return HdrSignal::Pq {
                        source: "ICC tone curve shape",
                    };
                }
                if hlg_err < CURVE_SHAPE_TOLERANCE {
                    return HdrSignal::Hlg {
                        source: "ICC tone curve shape",
                    };
                }
                if let Some(g) = curve.estimated_gamma(0.01) {
                    if !(0.9..=3.5).contains(&g) {
                        return HdrSignal::Unrecognised {
                            note: format!(
                                "the profile's red tone curve estimates gamma {g:.2}, outside the SDR range 0.9-3.5, and matches neither PQ nor HLG; no HDR claim is made"
                            ),
                        };
                    }
                }
            }
        }
    }
    HdrSignal::None
}

/// Maximum per-sample deviation allowed when matching an ICC tone curve against the PQ or
/// HLG reference curve. 0.02 of full scale is tight enough that gamma 1.0-3.0 curves and
/// the sRGB piecewise curve are never mistaken for either (their deviation exceeds 0.1).
const CURVE_SHAPE_TOLERANCE: f32 = 0.02;

/// PQ (SMPTE ST 2084) EOTF: code value 0..1 → luminance in nits (0..10000).
pub fn pq_to_nits(v: f32) -> f32 {
    const M1: f32 = 2610.0 / 16384.0;
    const M2: f32 = 2523.0 / 4096.0 * 128.0;
    const C1: f32 = 3424.0 / 4096.0;
    const C2: f32 = 2413.0 / 4096.0 * 32.0;
    const C3: f32 = 2392.0 / 4096.0 * 32.0;
    let v = v.clamp(0.0, 1.0);
    let p = v.powf(1.0 / M2);
    let num = (p - C1).max(0.0);
    let den = C2 - C3 * p;
    if den <= 0.0 {
        return 0.0;
    }
    10_000.0 * (num / den).powf(1.0 / M1)
}

/// HLG (ARIB STD-B67) inverse OETF: code value 0..1 → scene linear 0..1
/// (before the OOTF; the system gamma is applied by the caller's display model).
pub fn hlg_to_scene_linear(v: f32) -> f32 {
    const A: f32 = 0.178_832_77;
    const B: f32 = 0.284_668_92;
    const C: f32 = 0.559_910_7;
    let v = v.clamp(0.0, 1.0);
    if v <= 0.5 {
        v * v / 3.0
    } else {
        (((v - C) / A).exp() + B) / 12.0
    }
}

/// Report of what a tone-mapping pass did, for the change summary and the UI label.
#[derive(Debug, Clone, PartialEq)]
pub struct ToneMapReport {
    /// Operator applied.
    pub operator: ToneMapOperator,
    /// Target peak nits requested.
    pub target_nits: f32,
    /// Highest linear value found in the source (in SDR-reference units).
    pub source_peak: f32,
    /// Fraction of colour samples that were above 1.0 before mapping.
    pub fraction_above_sdr_white: f64,
    /// Human summary for the report.
    pub summary: String,
}

fn luminance(r: f32, g: f32, b: f32) -> f32 {
    0.212_672_9 * r + 0.715_152_2 * g + 0.072_175_0 * b
}

/// Tone-map a **linear-light f32** raster in place, returning a new raster and a report.
///
/// The input must already be linear (`raster.color.linear == true` is asserted by the
/// caller; this function does not linearise). Alpha is untouched.
pub fn tone_map_linear(
    src: &Raster,
    operator: ToneMapOperator,
    target_nits: f32,
) -> DoResult<(Raster, ToneMapReport)> {
    let Samples::F32(values) = &src.samples else {
        return Err(do_types::error::DoError::internal(
            "tone mapping requires an f32 linear-light buffer",
        ));
    };
    let channels = src.channels as usize;
    let colour = if src.has_alpha() {
        channels - 1
    } else {
        channels
    };
    let lw = (target_nits / SDR_REFERENCE_NITS).max(1e-6);

    let mut peak = 0.0f32;
    let mut above = 0u64;
    let mut total = 0u64;
    let mut out = values.clone();
    let px = src.width as usize * src.height as usize;

    for p in 0..px {
        let base = p * channels;
        for c in 0..colour {
            let v = values[base + c];
            peak = peak.max(v);
            total += 1;
            if v > 1.0 {
                above += 1;
            }
        }
        match operator {
            ToneMapOperator::Clip => {
                for c in 0..colour {
                    out[base + c] = (values[base + c] / lw).clamp(0.0, 1.0);
                }
            }
            ToneMapOperator::ReinhardLuminance => {
                if colour >= 3 {
                    let (r, g, b) = (values[base], values[base + 1], values[base + 2]);
                    let l = luminance(r, g, b).max(0.0);
                    let scale = if l > 1e-8 {
                        let mapped = l * (1.0 + l / (lw * lw)) / (1.0 + l);
                        mapped / l
                    } else {
                        1.0
                    };
                    for c in 0..colour {
                        out[base + c] = (values[base + c] * scale).clamp(0.0, 1.0);
                    }
                } else {
                    for c in 0..colour {
                        let l = values[base + c].max(0.0);
                        out[base + c] = (l * (1.0 + l / (lw * lw)) / (1.0 + l)).clamp(0.0, 1.0);
                    }
                }
            }
        }
    }

    let fraction = if total == 0 {
        0.0
    } else {
        above as f64 / total as f64
    };
    let summary = match operator {
        ToneMapOperator::Clip => format!(
            "clipped to SDR after dividing by {target_nits:.0} nits / {SDR_REFERENCE_NITS:.0} nits; {:.2}% of samples were above SDR white and are lost",
            fraction * 100.0
        ),
        ToneMapOperator::ReinhardLuminance => format!(
            "extended Reinhard on Rec.709 luminance with white at {target_nits:.0} nits; source peak {peak:.3} (SDR-reference units), {:.2}% of samples above SDR white",
            fraction * 100.0
        ),
    };

    Ok((
        Raster {
            samples: Samples::F32(out),
            color: ColorInfo {
                linear: true,
                hdr_peak_nits: None,
                ..src.color.clone()
            },
            ..src.clone()
        },
        ToneMapReport {
            operator,
            target_nits,
            source_peak: peak,
            fraction_above_sdr_white: fraction,
            summary,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::capability::{PixelModel, SamplePrecision};
    use do_types::inspect::AlphaMode;

    fn linear_rgb(values: Vec<f32>) -> Raster {
        let n = (values.len() / 3) as u32;
        let mut r = Raster::new(
            n,
            1,
            3,
            PixelModel::Rgb,
            AlphaMode::None,
            SamplePrecision::Float32,
            Samples::F32(values),
            ColorInfo::default(),
        )
        .unwrap();
        r.color.linear = true;
        r
    }

    #[test]
    fn pq_eotf_matches_published_anchor_points() {
        // ST 2084: code 1.0 -> 10000 nits; code 0 -> 0 nits.
        assert!((pq_to_nits(1.0) - 10_000.0).abs() < 1.0);
        assert!(pq_to_nits(0.0) < 1e-3);
        // 100 nits sits at code value ~0.5081 (widely published table value).
        let v = pq_to_nits(0.508_078_4);
        assert!((v - 100.0).abs() < 1.0, "got {v} nits");
        // Monotonic.
        let mut prev = -1.0;
        for i in 0..=100 {
            let n = pq_to_nits(i as f32 / 100.0);
            assert!(n > prev, "PQ must be monotonic at {i}");
            prev = n;
        }
    }

    #[test]
    fn hlg_inverse_oetf_matches_the_reference_breakpoints() {
        assert!(hlg_to_scene_linear(0.0).abs() < 1e-9);
        // v = 0.5 is the join between the two segments: 0.25/3 = 1/12.
        assert!((hlg_to_scene_linear(0.5) - 1.0 / 12.0).abs() < 1e-6);
        // v = 1.0 maps to scene linear 1.0 by construction of a, b, c.
        assert!((hlg_to_scene_linear(1.0) - 1.0).abs() < 1e-4);
        let mut prev = -1.0;
        for i in 0..=100 {
            let n = hlg_to_scene_linear(i as f32 / 100.0);
            assert!(n >= prev, "HLG must be monotonic at {i}");
            prev = n;
        }
    }

    #[test]
    fn detects_pq_and_hlg_from_cicp() {
        let pq = Cicp {
            primaries: 9,
            transfer: 16,
            matrix: 9,
            full_range: true,
        };
        assert_eq!(detect_hdr(Some(pq), None), HdrSignal::Pq { source: "CICP" });
        let hlg = Cicp { transfer: 18, ..pq };
        assert_eq!(
            detect_hdr(Some(hlg), None),
            HdrSignal::Hlg { source: "CICP" }
        );
        let sdr = Cicp {
            primaries: 1,
            transfer: 13,
            matrix: 0,
            full_range: true,
        };
        assert_eq!(detect_hdr(Some(sdr), None), HdrSignal::None);
        assert_eq!(detect_hdr(None, None), HdrSignal::None);
    }

    #[test]
    fn detects_pq_from_an_icc_cicp_tag() {
        // Build an sRGB-primaries profile and stamp a PQ cicp tag onto it.
        let mut profile = lcms2::Profile::new_srgb();
        let vst = lcms2::VideoSignalType {
            ColourPrimaries: 9,
            TransferCharacteristics: 16,
            MatrixCoefficients: 0,
            VideoFullRangeFlag: 1,
        };
        assert!(profile.write_tag(TagSignature::CicpTag, Tag::VideoSignal(&vst)));
        let icc = profile.icc().unwrap();
        assert_eq!(
            cicp_from_icc(&icc),
            Some(Cicp {
                primaries: 9,
                transfer: 16,
                matrix: 0,
                full_range: true
            })
        );
        assert_eq!(
            detect_hdr(None, Some(&icc)),
            HdrSignal::Pq {
                source: "ICC cicp tag"
            }
        );
    }

    #[test]
    fn no_sdr_builtin_is_reported_as_hdr() {
        for p in [
            do_types::color::BuiltinProfile::Srgb,
            do_types::color::BuiltinProfile::SrgbLinear,
            do_types::color::BuiltinProfile::DisplayP3,
            do_types::color::BuiltinProfile::Rec2020,
            do_types::color::BuiltinProfile::ClayRgb1998,
            do_types::color::BuiltinProfile::LargeRgb,
        ] {
            let icc = crate::profiles::builtin_icc(p).unwrap();
            assert_eq!(detect_hdr(None, Some(&icc)), HdrSignal::None, "{p:?}");
        }
    }

    #[test]
    fn a_tabulated_pq_tone_curve_is_recognised_by_shape() {
        // An ICC profile that stores the PQ EOTF as a tabulated curve: this is how a real
        // Rec.2100 PQ ICC profile expresses a transfer function ICC parametric types
        // cannot describe.
        let table: Vec<u16> = (0..1024)
            .map(|i| {
                let v = i as f32 / 1023.0;
                ((pq_to_nits(v) / 10_000.0).clamp(0.0, 1.0) * 65535.0).round() as u16
            })
            .collect();
        let curve = lcms2::ToneCurve::new_tabulated(&table);
        let curves = [&curve, &curve, &curve];
        let profile = lcms2::Profile::new_rgb(
            &lcms2::CIExyY {
                x: 0.3127,
                y: 0.3290,
                Y: 1.0,
            },
            &lcms2::CIExyYTRIPLE {
                Red: lcms2::CIExyY {
                    x: 0.708,
                    y: 0.292,
                    Y: 1.0,
                },
                Green: lcms2::CIExyY {
                    x: 0.170,
                    y: 0.797,
                    Y: 1.0,
                },
                Blue: lcms2::CIExyY {
                    x: 0.131,
                    y: 0.046,
                    Y: 1.0,
                },
            },
            &curves,
        )
        .unwrap();
        let icc = profile.icc().unwrap();
        assert_eq!(
            detect_hdr(None, Some(&icc)),
            HdrSignal::Pq {
                source: "ICC tone curve shape"
            }
        );
    }

    #[test]
    fn clip_operator_loses_highlights_and_reports_it() {
        let src = linear_rgb(vec![0.5, 0.5, 0.5, 4.0, 4.0, 4.0]);
        let (out, report) = tone_map_linear(&src, ToneMapOperator::Clip, 100.0).unwrap();
        let Samples::F32(v) = &out.samples else {
            panic!()
        };
        assert!((v[0] - 0.5).abs() < 1e-6, "in-range value untouched");
        assert_eq!(v[3], 1.0, "out-of-range value clipped");
        assert!((report.source_peak - 4.0).abs() < 1e-6);
        assert!((report.fraction_above_sdr_white - 0.5).abs() < 1e-9);
        assert!(report.summary.contains("clipped"));
    }

    #[test]
    fn reinhard_compresses_highlights_and_keeps_hue_when_no_channel_clips() {
        // A bright but low-saturation highlight: the luminance scale keeps every channel
        // inside 0..1, so the chromaticity is preserved exactly.
        let src = linear_rgb(vec![0.2, 0.22, 0.24, 3.0, 3.2, 3.4]);
        let (out, report) =
            tone_map_linear(&src, ToneMapOperator::ReinhardLuminance, 400.0).unwrap();
        let Samples::F32(v) = &out.samples else {
            panic!()
        };
        assert!(
            v[5] < 1.0,
            "highlight compressed rather than clipped: {}",
            v[5]
        );
        assert!(v[3] < v[4] && v[4] < v[5], "ordering preserved");
        let r_in = 3.0f32 / 3.4;
        let r_out = v[3] / v[5];
        assert!(
            (r_in - r_out).abs() < 1e-4,
            "hue preserved: {r_in} vs {r_out}"
        );
        assert!(report.summary.contains("Reinhard"));
        assert!(v[0] < v[3], "a brighter scene value stays brighter");
    }

    #[test]
    fn reinhard_still_clips_saturated_out_of_range_channels() {
        // Documented limitation: extended Reinhard maps *luminance* into 0..1, so an
        // individual channel of a saturated colour can still exceed 1 and is clipped. The
        // operator therefore compresses more than Clip but does not guarantee no clipping.
        // Pixel 0: saturated and bright. Pixel 1: neutral at half the target peak.
        // Pixel 2: neutral exactly at the target peak.
        let src = linear_rgb(vec![2.0, 4.0, 8.0, 2.0, 2.0, 2.0, 4.0, 4.0, 4.0]);
        let (rein, _) = tone_map_linear(&src, ToneMapOperator::ReinhardLuminance, 400.0).unwrap();
        let (clip, _) = tone_map_linear(&src, ToneMapOperator::Clip, 400.0).unwrap();
        let (Samples::F32(r), Samples::F32(c)) = (&rein.samples, &clip.samples) else {
            panic!()
        };
        assert_eq!(r[2], 1.0, "saturated blue clips even under Reinhard");
        assert_eq!(c[2], 1.0, "and under Clip");
        // Extended Reinhard maps luminance == target peak exactly to 1.0, and rolls off
        // below it, so mid-tones are lifted relative to the plain linear scale.
        assert!(
            (r[6] - 1.0).abs() < 1e-4,
            "luminance at the target peak maps to 1.0: {}",
            r[6]
        );
        assert!(
            (r[3] - 0.75).abs() < 1e-4,
            "half-peak neutral follows the extended Reinhard curve: {}",
            r[3]
        );
        assert!(
            (c[3] - 0.5).abs() < 1e-4,
            "Clip is a plain linear scale: {}",
            c[3]
        );
        assert!(
            r[3] > c[3],
            "the operators genuinely differ: {r:?} vs {c:?}"
        );
    }

    #[test]
    fn tone_mapping_leaves_alpha_alone() {
        let mut src = Raster::new(
            2,
            1,
            4,
            PixelModel::Rgba,
            AlphaMode::Straight,
            SamplePrecision::Float32,
            Samples::F32(vec![3.0, 3.0, 3.0, 0.25, 0.5, 0.5, 0.5, 0.75]),
            ColorInfo::default(),
        )
        .unwrap();
        src.color.linear = true;
        for op in [ToneMapOperator::Clip, ToneMapOperator::ReinhardLuminance] {
            let (out, _) = tone_map_linear(&src, op, 203.0).unwrap();
            let Samples::F32(v) = &out.samples else {
                panic!()
            };
            assert_eq!(v[3], 0.25, "{op:?} must not touch alpha");
            assert_eq!(v[7], 0.75, "{op:?} must not touch alpha");
        }
    }
}
