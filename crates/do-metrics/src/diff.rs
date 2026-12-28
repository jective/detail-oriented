//! Absolute-difference views.
//!
//! These are **diagnostics, not scores**. Each one is a separate view with its own legend
//! and its own units, and each is labelled with what it actually is. None of them is a
//! SSIMULACRA2 map: SSIMULACRA2 produces a single number, and the only per-pixel
//! perceptual map in this build is Butteraugli's own (see [`crate::tools`]).
//!
//! Raw values are normalised to *fraction of full scale* (0..=1) so that an 8-bit and a
//! 16-bit comparison have the same units. Display is a grayscale ramp: a raw value of
//! `1 / amplification` reaches white, everything above it clamps. The legend on the
//! returned map states exactly that range, so an amplified map can never be read as a
//! measurement.

use crate::image::{Rgb, Rgba};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::metrics::DifferenceMapKind;

/// A raw difference plane plus what its numbers mean.
#[derive(Debug, Clone, PartialEq)]
pub struct DiffPlane {
    /// Which diagnostic this is.
    pub kind: DifferenceMapKind,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// `width * height` raw values, in the units named by `units`.
    pub values: Vec<f64>,
    /// Units of `values`.
    pub units: String,
    /// Largest raw value present.
    pub max_value: f64,
}

fn same_geometry(a: &Rgb, b: &Rgb) -> DoResult<()> {
    if a.width != b.width || a.height != b.height || a.depth != b.depth {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "a difference map needs two images of the same size and precision",
        )
        .with_detail(format!(
            "{}x{}@{} vs {}x{}@{}",
            a.width, a.height, a.depth, b.width, b.height, b.depth
        )));
    }
    Ok(())
}

const FRACTION: &str = "absolute difference, fraction of full scale (0–1)";

/// Maximum of the per-channel absolute differences, over R, G and B.
pub fn abs_rgb(a: &Rgb, b: &Rgb) -> DoResult<DiffPlane> {
    same_geometry(a, b)?;
    let peak = f64::from(a.max_value());
    let mut values = Vec::with_capacity(a.px.len() / 3);
    for (pa, pb) in a.px.chunks_exact(3).zip(b.px.chunks_exact(3)) {
        let d = (0..3)
            .map(|c| (f64::from(pa[c]) - f64::from(pb[c])).abs())
            .fold(0f64, f64::max);
        values.push(d / peak);
    }
    Ok(finish(DifferenceMapKind::AbsRgb, a, values, FRACTION))
}

/// Absolute difference of Rec.709 luma of the non-linear sRGB samples.
pub fn abs_luma(a: &Rgb, b: &Rgb) -> DoResult<DiffPlane> {
    same_geometry(a, b)?;
    let peak = f64::from(a.max_value());
    let mut values = Vec::with_capacity(a.px.len() / 3);
    for (pa, pb) in a.px.chunks_exact(3).zip(b.px.chunks_exact(3)) {
        let ya = luma(pa);
        let yb = luma(pb);
        values.push((ya - yb).abs() / peak);
    }
    Ok(finish(DifferenceMapKind::AbsLuma, a, values, FRACTION))
}

/// Magnitude of the Cb/Cr difference, `sqrt(dCb^2 + dCr^2)`.
///
/// Cb and Cr are the Rec.709 full-range chroma of the non-linear sRGB samples. Their
/// ranges are ±0.5 of full scale, so the magnitude can exceed 1.0 only in the corners of
/// the cube; values are reported as they come out, not clamped.
pub fn abs_chroma(a: &Rgb, b: &Rgb) -> DoResult<DiffPlane> {
    same_geometry(a, b)?;
    let peak = f64::from(a.max_value());
    let mut values = Vec::with_capacity(a.px.len() / 3);
    for (pa, pb) in a.px.chunks_exact(3).zip(b.px.chunks_exact(3)) {
        let (cba, cra) = chroma(pa);
        let (cbb, crb) = chroma(pb);
        let dcb = (cba - cbb) / peak;
        let dcr = (cra - crb) / peak;
        values.push((dcb * dcb + dcr * dcr).sqrt());
    }
    Ok(finish(
        DifferenceMapKind::AbsChroma,
        a,
        values,
        "Cb/Cr difference magnitude, fraction of full scale (0–1)",
    ))
}

/// Absolute difference of the alpha channels, before compositing.
pub fn abs_alpha(a: &Rgba, b: &Rgba) -> DoResult<DiffPlane> {
    if a.width != b.width || a.height != b.height || a.depth != b.depth {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "an alpha difference needs two images of the same size and precision",
        ));
    }
    let peak = f64::from(a.max_value());
    let values: Vec<f64> =
        a.px.chunks_exact(4)
            .zip(b.px.chunks_exact(4))
            .map(|(pa, pb)| (f64::from(pa[3]) - f64::from(pb[3])).abs() / peak)
            .collect();
    let max_value = values.iter().copied().fold(0f64, f64::max);
    Ok(DiffPlane {
        kind: DifferenceMapKind::Alpha,
        width: a.width,
        height: a.height,
        values,
        units: FRACTION.to_string(),
        max_value,
    })
}

fn finish(kind: DifferenceMapKind, a: &Rgb, values: Vec<f64>, units: &str) -> DiffPlane {
    let max_value = values.iter().copied().fold(0f64, f64::max);
    DiffPlane {
        kind,
        width: a.width,
        height: a.height,
        values,
        units: units.to_string(),
        max_value,
    }
}

fn luma(p: &[u16]) -> f64 {
    crate::psnr::LUMA_COEFFS[0] * f64::from(p[0])
        + crate::psnr::LUMA_COEFFS[1] * f64::from(p[1])
        + crate::psnr::LUMA_COEFFS[2] * f64::from(p[2])
}

/// Rec.709 full-range Cb/Cr, in sample units (not normalised).
fn chroma(p: &[u16]) -> (f64, f64) {
    let (r, g, b) = (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]));
    let y = crate::psnr::LUMA_COEFFS[0] * r
        + crate::psnr::LUMA_COEFFS[1] * g
        + crate::psnr::LUMA_COEFFS[2] * b;
    // Rec.709: Cb = (B - Y) / 1.8556, Cr = (R - Y) / 1.5748.
    ((b - y) / 1.8556, (r - y) / 1.5748)
}

/// Render a raw plane as an RGBA8 grayscale display buffer.
///
/// `displayed = clamp(raw * amplification, 0, 1) * 255`, replicated into R, G and B with
/// alpha 255. Returns the buffer and the raw value that reaches white.
pub fn render_gray_rgba8(plane: &DiffPlane, amplification: f64) -> (Vec<u8>, f64) {
    let amp = if amplification.is_finite() && amplification > 0.0 {
        amplification
    } else {
        1.0
    };
    let mut out = Vec::with_capacity(plane.values.len() * 4);
    for v in &plane.values {
        let g = ((v * amp).clamp(0.0, 1.0) * 255.0).round() as u8;
        out.extend_from_slice(&[g, g, g, 255]);
    }
    (out, 1.0 / amp)
}

/// Render a float map (Butteraugli's raw distances) as an RGBA8 grayscale display buffer
/// over an explicit `[lo, hi]` range. Returns the buffer.
pub fn render_range_rgba8(values: &[f32], lo: f64, hi: f64) -> Vec<u8> {
    let span = if hi > lo { hi - lo } else { 1.0 };
    let mut out = Vec::with_capacity(values.len() * 4);
    for v in values {
        let t = ((f64::from(*v) - lo) / span).clamp(0.0, 1.0);
        let g = (t * 255.0).round() as u8;
        out.extend_from_slice(&[g, g, g, 255]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(px: Vec<u16>) -> Rgb {
        Rgb {
            width: (px.len() / 3) as u32,
            height: 1,
            depth: 8,
            px,
        }
    }

    #[test]
    fn identical_images_have_an_empty_difference() {
        let a = rgb(vec![10, 20, 30, 200, 100, 5]);
        for p in [
            abs_rgb(&a, &a).unwrap(),
            abs_luma(&a, &a).unwrap(),
            abs_chroma(&a, &a).unwrap(),
        ] {
            assert_eq!(p.max_value, 0.0, "{:?}", p.kind);
            assert!(p.values.iter().all(|v| *v == 0.0));
        }
    }

    #[test]
    fn abs_rgb_takes_the_channel_maximum() {
        let a = rgb(vec![10, 10, 10]);
        let b = rgb(vec![11, 20, 10]);
        let p = abs_rgb(&a, &b).unwrap();
        assert!((p.values[0] - 10.0 / 255.0).abs() < 1e-12);
        assert_eq!(p.max_value, p.values[0]);
    }

    #[test]
    fn luma_difference_uses_rec709_weights() {
        let a = rgb(vec![0, 0, 0]);
        let b = rgb(vec![0, 255, 0]);
        let p = abs_luma(&a, &b).unwrap();
        assert!((p.values[0] - 0.7152).abs() < 1e-9);
    }

    /// A pure luma ramp has no chroma difference; a pure blue shift does.
    #[test]
    fn chroma_difference_ignores_luma_only_changes() {
        let a = rgb(vec![100, 100, 100]);
        let b = rgb(vec![150, 150, 150]);
        let p = abs_chroma(&a, &b).unwrap();
        assert!(p.values[0] < 1e-12, "{}", p.values[0]);

        let c = rgb(vec![100, 100, 160]);
        let p = abs_chroma(&a, &c).unwrap();
        assert!(p.values[0] > 0.01, "{}", p.values[0]);
    }

    #[test]
    fn alpha_difference_is_measured_before_compositing() {
        let mk = |alpha: u16| Rgba {
            width: 1,
            height: 1,
            depth: 8,
            px: vec![0, 0, 0, alpha],
        };
        let p = abs_alpha(&mk(0), &mk(255)).unwrap();
        assert_eq!(p.values, vec![1.0]);
        let p = abs_alpha(&mk(64), &mk(64)).unwrap();
        assert_eq!(p.max_value, 0.0);
    }

    #[test]
    fn amplification_scales_and_clamps_and_reports_its_top() {
        let plane = DiffPlane {
            kind: DifferenceMapKind::AbsRgb,
            width: 3,
            height: 1,
            values: vec![0.0, 0.1, 0.9],
            units: FRACTION.into(),
            max_value: 0.9,
        };
        let (buf, top) = render_gray_rgba8(&plane, 1.0);
        assert_eq!(top, 1.0);
        assert_eq!(buf[0], 0);
        assert_eq!(buf[4], 26); // 0.1 * 255 = 25.5 → 26
        assert_eq!(buf[8], 230);

        let (buf, top) = render_gray_rgba8(&plane, 10.0);
        assert!((top - 0.1).abs() < 1e-12);
        assert_eq!(buf[4], 255);
        assert_eq!(buf[8], 255);

        // A nonsensical amplification falls back to 1.0 rather than producing NaNs.
        let (_, top) = render_gray_rgba8(&plane, 0.0);
        assert_eq!(top, 1.0);
    }

    #[test]
    fn range_rendering_maps_the_endpoints() {
        let buf = render_range_rgba8(&[1.0, 2.0, 3.0], 1.0, 3.0);
        assert_eq!(buf[0], 0);
        assert_eq!(buf[4], 128);
        assert_eq!(buf[8], 255);
    }

    #[test]
    fn geometry_mismatch_is_an_error() {
        let a = rgb(vec![0, 0, 0]);
        let b = rgb(vec![0, 0, 0, 1, 1, 1]);
        assert_eq!(
            abs_rgb(&a, &b).unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );
    }
}
