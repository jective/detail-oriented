//! Geometry: orientation, crop, resize planning and density.
//!
//! Two rules shape this module.
//!
//! 1. **Density and resampling are different operations.** [`effective_density`] only
//!    ever produces metadata; nothing in it can change a pixel count. The one place a
//!    density participates in resampling is [`ResizeMode::Physical`], where the user
//!    explicitly asks for "this many centimetres at this many ppi".
//! 2. **Orientation is applied exactly once.** [`apply_orientation`] performs the
//!    transposition/flip in Rust (exact, no resampling, no colour management) and the
//!    caller is responsible for stamping `Orientation = 1` into the output metadata.
//!    Everything downstream — crop rectangles, masks, resize targets — is expressed in
//!    *oriented* coordinates.

use do_raster::{Raster, Samples};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::geometry::{
    CropAnchor, CropRect, Density, DensityChange, DensityUnit, LengthUnit, Orientation, ResizeMode,
    RoundingPolicy,
};

/// Width and height after the EXIF orientation is applied.
pub fn oriented_dims(width: u32, height: u32, o: Orientation) -> (u32, u32) {
    if o.swaps_dimensions() {
        (height, width)
    } else {
        (width, height)
    }
}

/// Apply an EXIF orientation to the samples. Exact: only a permutation of pixels.
///
/// EXIF orientation values (TIFF 6.0 tag 0x0112):
/// 1 = as stored, 2 = mirrored horizontally, 3 = rotated 180°, 4 = mirrored vertically,
/// 5 = transposed, 6 = rotated 90° CW, 7 = transverse, 8 = rotated 270° CW.
pub fn apply_orientation(src: &Raster, o: Orientation) -> DoResult<Raster> {
    if !o.is_valid() {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            format!("EXIF orientation {} is outside the valid range 1–8", o.0),
        ));
    }
    if o.0 == 1 {
        return Ok(src.clone());
    }
    let (w, h) = (src.width as usize, src.height as usize);
    let ch = src.channels as usize;
    let (ow, oh) = oriented_dims(src.width, src.height, o);

    // (dx, dy) -> (sx, sy) for each orientation, written out so the mapping is auditable.
    let map = |x: usize, y: usize| -> (usize, usize) {
        match o.0 {
            2 => (w - 1 - x, y),
            3 => (w - 1 - x, h - 1 - y),
            4 => (x, h - 1 - y),
            5 => (y, x),
            6 => (y, h - 1 - x),
            7 => (w - 1 - y, h - 1 - x),
            8 => (w - 1 - y, x),
            _ => (x, y),
        }
    };

    macro_rules! permute {
        ($v:expr, $ctor:path) => {{
            let v = $v;
            let mut out = vec![Default::default(); v.len()];
            for dy in 0..oh as usize {
                for dx in 0..ow as usize {
                    let (sx, sy) = map(dx, dy);
                    let s = (sy * w + sx) * ch;
                    let d = (dy * ow as usize + dx) * ch;
                    out[d..d + ch].copy_from_slice(&v[s..s + ch]);
                }
            }
            $ctor(out)
        }};
    }

    let samples = match &src.samples {
        Samples::U8(v) => permute!(v, Samples::U8),
        Samples::U16(v) => permute!(v, Samples::U16),
        Samples::F32(v) => permute!(v, Samples::F32),
    };
    Ok(Raster {
        width: ow,
        height: oh,
        samples,
        ..src.clone()
    })
}

/// Crop to a rectangle expressed in oriented pixel coordinates. Exact.
pub fn apply_crop(src: &Raster, rect: CropRect) -> DoResult<Raster> {
    if rect.width == 0 || rect.height == 0 {
        return Err(DoError::new(
            ErrorCode::ParameterOutOfRange,
            "a crop rectangle must have a non-zero width and height",
        ));
    }
    let right = rect.x as u64 + rect.width as u64;
    let bottom = rect.y as u64 + rect.height as u64;
    if right > src.width as u64 || bottom > src.height as u64 {
        return Err(DoError::new(
            ErrorCode::ParameterOutOfRange,
            format!(
                "crop {}×{}+{}+{} does not fit inside {}×{}",
                rect.width, rect.height, rect.x, rect.y, src.width, src.height
            ),
        ));
    }
    let ch = src.channels as usize;
    let sw = src.width as usize;
    let (x, y, cw, chh) = (
        rect.x as usize,
        rect.y as usize,
        rect.width as usize,
        rect.height as usize,
    );

    macro_rules! cut {
        ($v:expr, $ctor:path) => {{
            let v = $v;
            let mut out = Vec::with_capacity(cw * chh * ch);
            for row in 0..chh {
                let s = ((y + row) * sw + x) * ch;
                out.extend_from_slice(&v[s..s + cw * ch]);
            }
            $ctor(out)
        }};
    }

    let samples = match &src.samples {
        Samples::U8(v) => cut!(v, Samples::U8),
        Samples::U16(v) => cut!(v, Samples::U16),
        Samples::F32(v) => cut!(v, Samples::F32),
    };
    Ok(Raster {
        width: rect.width,
        height: rect.height,
        samples,
        ..src.clone()
    })
}

/// Offset of an anchored `inner` box inside an `outer` box.
pub fn anchor_offset(outer: (u32, u32), inner: (u32, u32), anchor: CropAnchor) -> (u32, u32) {
    let dx = outer.0.saturating_sub(inner.0);
    let dy = outer.1.saturating_sub(inner.1);
    let (cx, cy) = (dx / 2, dy / 2);
    match anchor {
        CropAnchor::TopLeft => (0, 0),
        CropAnchor::Top => (cx, 0),
        CropAnchor::TopRight => (dx, 0),
        CropAnchor::Left => (0, cy),
        // `Attention` is content-dependent; the caller resolves it with libvips and only
        // falls back to the centre when it cannot. Centre is the documented default here.
        CropAnchor::Center | CropAnchor::Attention => (cx, cy),
        CropAnchor::Right => (dx, cy),
        CropAnchor::BottomLeft => (0, dy),
        CropAnchor::Bottom => (cx, dy),
        CropAnchor::BottomRight => (dx, dy),
    }
}

fn round_with(v: f64, policy: RoundingPolicy) -> u32 {
    let r = match policy {
        RoundingPolicy::Nearest => v.round(),
        RoundingPolicy::Floor => v.floor(),
        RoundingPolicy::Ceil => v.ceil(),
    };
    r.max(1.0).min(u32::MAX as f64) as u32
}

fn to_inches(v: f64, unit: LengthUnit) -> f64 {
    match unit {
        LengthUnit::Inch => v,
        LengthUnit::Mm => v / 25.4,
        LengthUnit::Cm => v / 2.54,
    }
}

/// A resolved resampling plan in oriented coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResizePlan {
    /// Pixel size the resampler must produce.
    pub target_width: u32,
    /// Pixel size the resampler must produce.
    pub target_height: u32,
    /// Crop applied **after** resampling (fill-and-crop only), in resampled coordinates.
    pub crop_after: Option<CropRect>,
    /// True when nothing has to be resampled.
    pub identity: bool,
    /// True when the plan enlarges the image.
    pub upscales: bool,
}

impl ResizePlan {
    fn identity(w: u32, h: u32) -> Self {
        Self {
            target_width: w,
            target_height: h,
            crop_after: None,
            identity: true,
            upscales: false,
        }
    }
}

/// Resolve a [`ResizeMode`] into concrete pixel targets.
///
/// `width`/`height` are the dimensions *after* orientation and any explicit crop.
/// Upscaling is rejected unless `allow_upscale`, so a "print at 300 ppi" preset can never
/// quietly invent detail.
pub fn plan_resize(
    mode: &ResizeMode,
    rounding: RoundingPolicy,
    allow_upscale: bool,
    width: u32,
    height: u32,
) -> DoResult<ResizePlan> {
    if width == 0 || height == 0 {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "the image has a zero dimension",
        ));
    }
    let (fw, fh) = (width as f64, height as f64);
    let aspect = fw / fh;

    let mut plan = match mode {
        ResizeMode::None => ResizePlan::identity(width, height),
        ResizeMode::Percent { percent } => {
            if *percent <= 0.0 || !percent.is_finite() {
                return Err(DoError::new(
                    ErrorCode::ParameterOutOfRange,
                    format!("scale {percent}% is not a positive number"),
                ));
            }
            ResizePlan {
                target_width: round_with(fw * percent / 100.0, rounding),
                target_height: round_with(fh * percent / 100.0, rounding),
                crop_after: None,
                identity: (*percent - 100.0).abs() < f64::EPSILON,
                upscales: *percent > 100.0,
            }
        }
        ResizeMode::Absolute {
            width: tw,
            height: th,
            aspect_lock,
        } => {
            let (w2, h2) = match (tw, th) {
                (None, None) => {
                    return Err(DoError::new(
                        ErrorCode::IncompatibleParameters,
                        "an absolute resize needs at least a width or a height",
                    ))
                }
                (Some(w), None) => (*w, round_with(*w as f64 / aspect, rounding)),
                (None, Some(h)) => (round_with(*h as f64 * aspect, rounding), *h),
                (Some(w), Some(h)) => {
                    if *aspect_lock {
                        // Both given and the ratio is locked: fit inside the box.
                        let s = (*w as f64 / fw).min(*h as f64 / fh);
                        (round_with(fw * s, rounding), round_with(fh * s, rounding))
                    } else {
                        (*w, *h)
                    }
                }
            };
            ResizePlan {
                target_width: w2,
                target_height: h2,
                crop_after: None,
                identity: w2 == width && h2 == height,
                upscales: w2 > width || h2 > height,
            }
        }
        ResizeMode::LongEdge { pixels } | ResizeMode::ShortEdge { pixels } => {
            let long = matches!(mode, ResizeMode::LongEdge { .. });
            let edge = if long { fw.max(fh) } else { fw.min(fh) };
            if *pixels == 0 {
                return Err(DoError::new(
                    ErrorCode::ParameterOutOfRange,
                    "the target edge must be at least 1 pixel",
                ));
            }
            let s = *pixels as f64 / edge;
            let (w2, h2) = (round_with(fw * s, rounding), round_with(fh * s, rounding));
            ResizePlan {
                target_width: w2,
                target_height: h2,
                crop_after: None,
                identity: w2 == width && h2 == height,
                upscales: s > 1.0,
            }
        }
        ResizeMode::FitWithin {
            width: bw,
            height: bh,
        } => {
            if *bw == 0 || *bh == 0 {
                return Err(DoError::new(
                    ErrorCode::ParameterOutOfRange,
                    "the fit box must have a non-zero width and height",
                ));
            }
            let s = (*bw as f64 / fw).min(*bh as f64 / fh);
            let (w2, h2) = (round_with(fw * s, rounding), round_with(fh * s, rounding));
            ResizePlan {
                target_width: w2,
                target_height: h2,
                crop_after: None,
                identity: w2 == width && h2 == height,
                upscales: s > 1.0,
            }
        }
        ResizeMode::FillAndCrop {
            width: bw,
            height: bh,
            anchor,
        } => {
            if *bw == 0 || *bh == 0 {
                return Err(DoError::new(
                    ErrorCode::ParameterOutOfRange,
                    "the fill box must have a non-zero width and height",
                ));
            }
            let s = (*bw as f64 / fw).max(*bh as f64 / fh);
            let (w2, h2) = (round_with(fw * s, rounding), round_with(fh * s, rounding));
            let cw = (*bw).min(w2);
            let chh = (*bh).min(h2);
            let (ox, oy) = anchor_offset((w2, h2), (cw, chh), *anchor);
            ResizePlan {
                target_width: w2,
                target_height: h2,
                crop_after: Some(CropRect {
                    x: ox,
                    y: oy,
                    width: cw,
                    height: chh,
                }),
                identity: false,
                upscales: s > 1.0,
            }
        }
        ResizeMode::Physical {
            width: pw,
            height: ph,
            unit,
            ppi,
        } => {
            if *ppi <= 0.0 || !ppi.is_finite() {
                return Err(DoError::new(
                    ErrorCode::ParameterOutOfRange,
                    format!("{ppi} ppi is not a positive density"),
                ));
            }
            let w2 = round_with(to_inches(*pw, *unit) * ppi, rounding);
            let h2 = round_with(to_inches(*ph, *unit) * ppi, rounding);
            ResizePlan {
                target_width: w2,
                target_height: h2,
                crop_after: None,
                identity: w2 == width && h2 == height,
                upscales: w2 > width || h2 > height,
            }
        }
    };

    if plan.target_width == width && plan.target_height == height && plan.crop_after.is_none() {
        plan.identity = true;
        plan.upscales = false;
    }
    if plan.upscales && !allow_upscale {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            format!(
                "the requested size {}×{} is larger than the source {}×{} and upscaling is off",
                plan.target_width, plan.target_height, width, height
            ),
        )
        .with_detail(
            "Enlarging cannot add detail; DetailOriented refuses it unless it is asked for explicitly.",
        )
        .with_suggestion("Turn on \"allow upscaling\" if a larger output really is wanted"));
    }
    Ok(plan)
}

/// The density the output should carry. **Never** changes pixel counts.
///
/// `source` is the density read from the file (`None` when the file did not state one —
/// which stays unknown rather than becoming a guess).
pub fn effective_density(source: Option<Density>, change: &DensityChange) -> Option<Density> {
    match change {
        DensityChange::Preserve => source,
        DensityChange::Remove => None,
        DensityChange::Set { x, y, unit } => Some(Density {
            x: *x,
            y: *y,
            unit: *unit,
        }),
    }
}

/// Print size of `width`×`height` pixels at `density`, in `unit`.
///
/// `None` when the density is unknown or carries no physical unit — a ratio-only density
/// (JFIF units = 0) states an aspect, not a size, and this function will not invent one.
pub fn print_size(
    density: Option<Density>,
    width: u32,
    height: u32,
    unit: LengthUnit,
) -> Option<(f64, f64)> {
    let d = density?;
    let (px, py) = d.to_ppi()?;
    if px <= 0.0 || py <= 0.0 {
        return None;
    }
    let (wi, hi) = (width as f64 / px, height as f64 / py);
    Some(match unit {
        LengthUnit::Inch => (wi, hi),
        LengthUnit::Mm => (wi * 25.4, hi * 25.4),
        LengthUnit::Cm => (wi * 2.54, hi * 2.54),
    })
}

/// The EXIF `ResolutionUnit` code for a density unit, and the density expressed in it.
///
/// EXIF can only say "per inch" (2) or "per centimetre" (3); a metre-based PNG `pHYs`
/// density is converted to per-centimetre, and a unit-less ratio has no EXIF form.
pub fn exif_resolution(d: Density) -> Option<(f64, f64, u16)> {
    match d.unit {
        DensityUnit::PerInch => Some((d.x, d.y, 2)),
        DensityUnit::PerCm => Some((d.x, d.y, 3)),
        DensityUnit::PerMeter => Some((d.x / 100.0, d.y / 100.0, 3)),
        DensityUnit::NoUnit => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_raster::ColorInfo;
    use do_types::capability::{PixelModel, SamplePrecision};
    use do_types::inspect::AlphaMode;

    /// 2×3 gray ramp: rows [1,2] [3,4] [5,6].
    fn ramp() -> Raster {
        Raster::new(
            2,
            3,
            1,
            PixelModel::Gray,
            AlphaMode::None,
            SamplePrecision::Int8,
            Samples::U8(vec![1, 2, 3, 4, 5, 6]),
            ColorInfo::default(),
        )
        .unwrap()
    }

    fn bytes(r: &Raster) -> Vec<u8> {
        match &r.samples {
            Samples::U8(v) => v.clone(),
            _ => panic!("expected u8"),
        }
    }

    #[test]
    fn all_eight_orientations_are_exact_permutations() {
        let src = ramp();
        for o in 1..=8u8 {
            let out = apply_orientation(&src, Orientation(o)).unwrap();
            let (ew, eh) = oriented_dims(2, 3, Orientation(o));
            assert_eq!((out.width, out.height), (ew, eh), "orientation {o}");
            let mut a = bytes(&out);
            let mut b = bytes(&src);
            a.sort_unstable();
            b.sort_unstable();
            assert_eq!(a, b, "orientation {o} must only permute samples");
        }
        assert_eq!(
            bytes(&apply_orientation(&src, Orientation(1)).unwrap()),
            vec![1, 2, 3, 4, 5, 6]
        );
        assert_eq!(
            bytes(&apply_orientation(&src, Orientation(2)).unwrap()),
            vec![2, 1, 4, 3, 6, 5]
        );
        assert_eq!(
            bytes(&apply_orientation(&src, Orientation(3)).unwrap()),
            vec![6, 5, 4, 3, 2, 1]
        );
        assert_eq!(
            bytes(&apply_orientation(&src, Orientation(4)).unwrap()),
            vec![5, 6, 3, 4, 1, 2]
        );
        // 5 = transpose: 3×2 with columns of the source becoming rows.
        assert_eq!(
            bytes(&apply_orientation(&src, Orientation(5)).unwrap()),
            vec![1, 3, 5, 2, 4, 6]
        );
        // 6 = rotate 90° clockwise.
        assert_eq!(
            bytes(&apply_orientation(&src, Orientation(6)).unwrap()),
            vec![5, 3, 1, 6, 4, 2]
        );
        assert_eq!(
            bytes(&apply_orientation(&src, Orientation(7)).unwrap()),
            vec![6, 4, 2, 5, 3, 1]
        );
        assert_eq!(
            bytes(&apply_orientation(&src, Orientation(8)).unwrap()),
            vec![2, 4, 6, 1, 3, 5]
        );
    }

    #[test]
    fn orientation_round_trip_returns_the_original() {
        // Applying 6 (90° CW) then 8 (270° CW) is the identity.
        let src = ramp();
        let a = apply_orientation(&src, Orientation(6)).unwrap();
        let b = apply_orientation(&a, Orientation(8)).unwrap();
        assert_eq!(bytes(&b), bytes(&src));
        assert_eq!((b.width, b.height), (src.width, src.height));
    }

    #[test]
    fn invalid_orientation_is_an_error_not_a_guess() {
        assert!(apply_orientation(&ramp(), Orientation(9)).is_err());
        assert!(apply_orientation(&ramp(), Orientation(0)).is_err());
    }

    #[test]
    fn crop_is_exact_and_bounds_checked() {
        let src = ramp();
        let out = apply_crop(
            &src,
            CropRect {
                x: 0,
                y: 1,
                width: 2,
                height: 2,
            },
        )
        .unwrap();
        assert_eq!(bytes(&out), vec![3, 4, 5, 6]);
        assert!(apply_crop(
            &src,
            CropRect {
                x: 1,
                y: 0,
                width: 2,
                height: 1
            }
        )
        .is_err());
        assert!(apply_crop(
            &src,
            CropRect {
                x: 0,
                y: 0,
                width: 0,
                height: 1
            }
        )
        .is_err());
    }

    #[test]
    fn upscaling_is_refused_unless_asked_for() {
        let m = ResizeMode::Percent { percent: 200.0 };
        assert!(plan_resize(&m, RoundingPolicy::Nearest, false, 100, 50).is_err());
        let p = plan_resize(&m, RoundingPolicy::Nearest, true, 100, 50).unwrap();
        assert_eq!((p.target_width, p.target_height), (200, 100));
        assert!(p.upscales);
    }

    #[test]
    fn rounding_policy_is_honoured() {
        let m = ResizeMode::Percent { percent: 33.0 };
        let n = plan_resize(&m, RoundingPolicy::Nearest, false, 100, 100).unwrap();
        let f = plan_resize(&m, RoundingPolicy::Floor, false, 100, 100).unwrap();
        let c = plan_resize(&m, RoundingPolicy::Ceil, false, 100, 100).unwrap();
        assert_eq!(n.target_width, 33);
        assert_eq!(f.target_width, 33);
        assert_eq!(c.target_width, 33);
        let m = ResizeMode::Percent { percent: 33.5 };
        assert_eq!(
            plan_resize(&m, RoundingPolicy::Floor, false, 100, 100)
                .unwrap()
                .target_width,
            33
        );
        assert_eq!(
            plan_resize(&m, RoundingPolicy::Ceil, false, 100, 100)
                .unwrap()
                .target_width,
            34
        );
        assert_eq!(
            plan_resize(&m, RoundingPolicy::Nearest, false, 100, 100)
                .unwrap()
                .target_width,
            34
        );
    }

    #[test]
    fn fit_within_and_fill_and_crop_differ() {
        let fit = plan_resize(
            &ResizeMode::FitWithin {
                width: 100,
                height: 100,
            },
            RoundingPolicy::Nearest,
            false,
            200,
            100,
        )
        .unwrap();
        assert_eq!((fit.target_width, fit.target_height), (100, 50));
        assert!(fit.crop_after.is_none());

        let fill = plan_resize(
            &ResizeMode::FillAndCrop {
                width: 100,
                height: 100,
                anchor: CropAnchor::Center,
            },
            RoundingPolicy::Nearest,
            false,
            200,
            100,
        )
        .unwrap();
        assert_eq!((fill.target_width, fill.target_height), (200, 100));
        let c = fill.crop_after.unwrap();
        assert_eq!((c.width, c.height), (100, 100));
        assert_eq!((c.x, c.y), (50, 0));
    }

    #[test]
    fn physical_target_uses_the_requested_ppi_only() {
        let p = plan_resize(
            &ResizeMode::Physical {
                width: 10.0,
                height: 15.0,
                unit: LengthUnit::Cm,
                ppi: 300.0,
            },
            RoundingPolicy::Nearest,
            true,
            100,
            100,
        )
        .unwrap();
        // 10 cm = 3.937 in × 300 ppi = 1181 px; 15 cm = 5.906 in × 300 = 1772 px.
        assert_eq!((p.target_width, p.target_height), (1181, 1772));
    }

    #[test]
    fn density_change_never_touches_pixels() {
        let src = Some(Density {
            x: 72.0,
            y: 72.0,
            unit: DensityUnit::PerInch,
        });
        assert_eq!(effective_density(src, &DensityChange::Preserve), src);
        assert_eq!(effective_density(src, &DensityChange::Remove), None);
        let set = effective_density(
            src,
            &DensityChange::Set {
                x: 300.0,
                y: 300.0,
                unit: DensityUnit::PerInch,
            },
        )
        .unwrap();
        assert_eq!(set.x, 300.0);
        // And the resize plan for "no resize" is still the identity, whatever the density.
        let p = plan_resize(&ResizeMode::None, RoundingPolicy::Nearest, false, 640, 480).unwrap();
        assert!(p.identity);
        assert_eq!((p.target_width, p.target_height), (640, 480));
    }

    #[test]
    fn print_size_is_unknown_when_the_density_is() {
        assert_eq!(print_size(None, 300, 300, LengthUnit::Inch), None);
        assert_eq!(
            print_size(
                Some(Density {
                    x: 1.0,
                    y: 1.0,
                    unit: DensityUnit::NoUnit
                }),
                300,
                300,
                LengthUnit::Inch
            ),
            None
        );
        let (w, h) = print_size(
            Some(Density {
                x: 300.0,
                y: 300.0,
                unit: DensityUnit::PerInch,
            }),
            900,
            600,
            LengthUnit::Inch,
        )
        .unwrap();
        assert!((w - 3.0).abs() < 1e-9 && (h - 2.0).abs() < 1e-9);
    }

    #[test]
    fn exif_resolution_has_no_form_for_a_unitless_ratio() {
        assert_eq!(
            exif_resolution(Density {
                x: 2.0,
                y: 1.0,
                unit: DensityUnit::NoUnit
            }),
            None
        );
        assert_eq!(
            exif_resolution(Density {
                x: 5000.0,
                y: 5000.0,
                unit: DensityUnit::PerMeter
            }),
            Some((50.0, 50.0, 3))
        );
    }
}
