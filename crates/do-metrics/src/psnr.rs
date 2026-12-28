//! PSNR — peak signal-to-noise ratio. Built in, not delegated to a helper.
//!
//! `PSNR = 10 * log10(peak^2 / MSE)` with `peak` the full-scale sample value of the
//! buffers being compared (255 at 8 bits, 65535 at 16 bits) and `MSE` the mean squared
//! error over the samples in question. Both images must have the same geometry and depth.
//!
//! Reported per channel (R, G, B), for luma, and over RGB together. The RGB figure pools
//! the squared error of all three channels into one mean — the conventional definition,
//! and *not* the arithmetic mean of the three per-channel dB values, which is a different
//! (larger) number.
//!
//! Luma is Rec.709 `Y' = 0.2126 R' + 0.7152 G' + 0.0722 B'` computed on the **non-linear**
//! sRGB samples, i.e. luma of the encoded signal, which is what "PSNR-Y" means in codec
//! literature. It is not a photometric luminance.
//!
//! Identical inputs give MSE = 0, for which PSNR is infinite. JSON has no infinity, so
//! [`Psnr::CAP_DB`] is reported instead and the score carries a note saying the inputs
//! were sample-identical.

use crate::image::Rgb;
use do_types::error::{DoError, DoResult, ErrorCode};

/// Rec.709 luma coefficients applied to non-linear sRGB samples.
pub const LUMA_COEFFS: [f64; 3] = [0.2126, 0.7152, 0.0722];

/// PSNR of one comparison, in decibels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Psnr {
    /// Pooled over R, G and B.
    pub rgb: f64,
    /// Red channel.
    pub r: f64,
    /// Green channel.
    pub g: f64,
    /// Blue channel.
    pub b: f64,
    /// Rec.709 luma of the non-linear samples.
    pub luma: f64,
    /// True when every sample matched, so the true value is infinite.
    pub identical: bool,
}

impl Psnr {
    /// Finite stand-in reported for a zero mean squared error.
    pub const CAP_DB: f64 = 999.0;
}

fn db(mse: f64, peak: f64) -> f64 {
    if mse <= 0.0 {
        Psnr::CAP_DB
    } else {
        10.0 * (peak * peak / mse).log10()
    }
}

/// Compute PSNR between two opaque RGB images of identical geometry and depth.
pub fn psnr(a: &Rgb, b: &Rgb) -> DoResult<Psnr> {
    psnr_many(&[(a, b)])
}

/// Compute one PSNR figure pooled over several image pairs.
///
/// Used by sampled measurements: the squared error of every pair is added into one sum
/// before the logarithm, which is the *exact* PSNR of the union of those samples. That is
/// the one aggregation in this crate that needs no apology — unlike SSIMULACRA2, PSNR is a
/// mean of squared errors and means of disjoint sample sets do combine.
///
/// Every pair must share the same bit depth, since the peak is derived from it.
pub fn psnr_many(pairs: &[(&Rgb, &Rgb)]) -> DoResult<Psnr> {
    let Some((first, _)) = pairs.first() else {
        return Err(DoError::new(
            ErrorCode::ParameterOutOfRange,
            "PSNR needs at least one image pair",
        ));
    };
    let depth = first.depth;
    let peak = f64::from(first.max_value());
    let mut n = 0usize;
    let mut se = [0f64; 3];
    let mut se_luma = 0f64;

    for (a, b) in pairs {
        if a.width != b.width || a.height != b.height || a.depth != b.depth {
            return Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                "PSNR needs two images of the same size and precision",
            )
            .with_detail(format!(
                "{}x{}@{} vs {}x{}@{}",
                a.width, a.height, a.depth, b.width, b.height, b.depth
            )));
        }
        if a.depth != depth {
            return Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                "PSNR cannot pool samples of different bit depths",
            )
            .with_detail(format!("{} bits and {} bits in one pool", depth, a.depth)));
        }
        n += a.px.len() / 3;
        for (pa, pb) in a.px.chunks_exact(3).zip(b.px.chunks_exact(3)) {
            let mut ya = 0f64;
            let mut yb = 0f64;
            for c in 0..3 {
                let va = f64::from(pa[c]);
                let vb = f64::from(pb[c]);
                let d = va - vb;
                se[c] += d * d;
                ya += LUMA_COEFFS[c] * va;
                yb += LUMA_COEFFS[c] * vb;
            }
            let dy = ya - yb;
            se_luma += dy * dy;
        }
    }

    if n == 0 {
        return Err(DoError::new(
            ErrorCode::ParameterOutOfRange,
            "PSNR needs at least one pixel",
        ));
    }
    let np = n as f64;
    let mse_rgb = (se[0] + se[1] + se[2]) / (np * 3.0);
    Ok(Psnr {
        rgb: db(mse_rgb, peak),
        r: db(se[0] / np, peak),
        g: db(se[1] / np, peak),
        b: db(se[2] / np, peak),
        luma: db(se_luma / np, peak),
        identical: mse_rgb == 0.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(depth: u8, px: Vec<u16>) -> Rgb {
        Rgb {
            width: (px.len() / 3) as u32,
            height: 1,
            depth,
            px,
        }
    }

    #[test]
    fn identical_images_report_the_cap_and_are_flagged() {
        let a = img(8, vec![10, 20, 30, 40, 50, 60]);
        let p = psnr(&a, &a).unwrap();
        assert!(p.identical);
        assert_eq!(p.rgb, Psnr::CAP_DB);
        assert_eq!(p.luma, Psnr::CAP_DB);
    }

    /// A uniform error of 1 LSB at 8 bits gives MSE = 1, so PSNR = 20*log10(255)
    /// = 48.130803608679…  dB. Hand-checkable and independent of the image content.
    #[test]
    fn one_lsb_error_matches_the_closed_form() {
        let a = img(8, vec![100, 100, 100, 200, 200, 200]);
        let b = img(8, vec![101, 101, 101, 201, 201, 201]);
        let p = psnr(&a, &b).unwrap();
        let expect = 20.0 * 255f64.log10();
        assert!((p.rgb - expect).abs() < 1e-9, "rgb {} vs {expect}", p.rgb);
        assert!((p.r - expect).abs() < 1e-9);
        assert!((p.g - expect).abs() < 1e-9);
        assert!((p.b - expect).abs() < 1e-9);
        // Luma error is also exactly 1 because the coefficients sum to 1.
        assert!((p.luma - expect).abs() < 1e-9);
        assert!(!p.identical);
    }

    /// At 16 bits the same 1-LSB error gives 20*log10(65535) = 96.3295986…  dB.
    #[test]
    fn peak_follows_the_bit_depth() {
        let a = img(16, vec![1000, 1000, 1000]);
        let b = img(16, vec![1001, 1001, 1001]);
        let p = psnr(&a, &b).unwrap();
        let expect = 20.0 * 65535f64.log10();
        assert!((p.rgb - expect).abs() < 1e-9, "{} vs {expect}", p.rgb);
    }

    /// Black against white at 8 bits: MSE = 255^2, so PSNR = 0 dB exactly.
    #[test]
    fn extremes_give_zero_db() {
        let a = img(8, vec![0, 0, 0]);
        let b = img(8, vec![255, 255, 255]);
        let p = psnr(&a, &b).unwrap();
        assert!(p.rgb.abs() < 1e-12, "{}", p.rgb);
        assert!(p.luma.abs() < 1e-12, "{}", p.luma);
    }

    /// The pooled RGB figure is not the mean of the per-channel dB values.
    #[test]
    fn pooled_rgb_differs_from_the_channel_mean() {
        let a = img(8, vec![10, 10, 10]);
        let b = img(8, vec![10, 12, 18]);
        let p = psnr(&a, &b).unwrap();
        let se = [0f64, 4.0, 64.0];
        let expect = 10.0 * (255f64 * 255.0 / ((se[0] + se[1] + se[2]) / 3.0)).log10();
        assert!((p.rgb - expect).abs() < 1e-9);
        let mean_of_db = (p.r + p.g + p.b) / 3.0;
        assert!((p.rgb - mean_of_db).abs() > 1.0);
    }

    #[test]
    fn geometry_mismatch_is_an_error() {
        let a = img(8, vec![0, 0, 0]);
        let b = img(8, vec![0, 0, 0, 1, 1, 1]);
        assert_eq!(
            psnr(&a, &b).unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );
    }

    /// Pooling two tiles must give the same answer as one image holding both tiles'
    /// samples — that is what makes sampled PSNR exact rather than a survey.
    #[test]
    fn pooling_tiles_equals_measuring_them_as_one_image() {
        let a1 = img(8, vec![10, 10, 10]);
        let b1 = img(8, vec![12, 10, 10]);
        let a2 = img(8, vec![200, 100, 50]);
        let b2 = img(8, vec![200, 100, 58]);
        let pooled = psnr_many(&[(&a1, &b1), (&a2, &b2)]).unwrap();

        let whole_a = img(8, vec![10, 10, 10, 200, 100, 50]);
        let whole_b = img(8, vec![12, 10, 10, 200, 100, 58]);
        let single = psnr(&whole_a, &whole_b).unwrap();
        assert!((pooled.rgb - single.rgb).abs() < 1e-12);
        assert!((pooled.luma - single.luma).abs() < 1e-12);
        assert!((pooled.b - single.b).abs() < 1e-12);
    }

    #[test]
    fn pooling_refuses_mixed_bit_depths_and_an_empty_pool() {
        let a = img(8, vec![0, 0, 0]);
        let wide = img(16, vec![0, 0, 0]);
        assert_eq!(
            psnr_many(&[(&a, &a), (&wide, &wide)]).unwrap_err().code,
            ErrorCode::IncompatibleParameters
        );
        assert_eq!(
            psnr_many(&[]).unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );
    }
}
