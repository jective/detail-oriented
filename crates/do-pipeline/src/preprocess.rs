//! Preprocessing: denoise (bilateral, non-local means) and unsharp masking.
//!
//! Defaults are **off** — [`do_types::settings::Denoise::Off`] and
//! [`do_types::settings::Preprocess::sharpen`] `= None`. Nothing in this module runs
//! unless the user asked for it, and every control maps to a term in the formula below,
//! not to an opaque "strength 1–10".
//!
//! # Working space
//!
//! Filtering happens on `f32` samples normalised to 0..1 **in the raster's own encoding**
//! (i.e. the values as stored, not linear light). Independent luma/chroma treatment uses
//! a BT.601 full-range Y′CbCr decomposition of those stored values:
//!
//! ```text
//! Y  = 0.299 R + 0.587 G + 0.114 B
//! Cb = (B − Y) / 1.772 + 0.5
//! Cr = (R − Y) / 1.402 + 0.5
//! ```
//!
//! This is a *decorrelation basis for filtering*, not a colour-managed conversion: it is
//! exactly invertible in f32 and no profile is consulted. Grayscale images have a luma
//! plane only; asking for chroma-only filtering on them is a no-op and is reported.
//!
//! The alpha channel is never filtered. Denoising alpha would move object edges.
//!
//! # Bilateral denoise
//!
//! For each output sample, over a window of radius `r = ceil(2 · sigma_spatial)`:
//!
//! ```text
//! w(dx,dy) = exp(−(dx²+dy²) / (2·sigma_spatial²)) · exp(−(Δv)² / (2·sigma_range²))
//! out      = Σ w·v / Σ w
//! ```
//!
//! `sigma_spatial` is in pixels; `sigma_range` is in normalised sample units (0..1), so
//! `0.05` means "samples more than about 13/255 apart stop influencing each other".
//! Cost is O(w·h·r²) per filtered plane.
//!
//! # Non-local means denoise
//!
//! For each output sample, over a search window of side `search_window` and patches of
//! side `patch_size`:
//!
//! ```text
//! d²       = mean squared difference between the two patches
//! w        = exp(−d² / h²),  h = strength (normalised sample units)
//! out      = Σ w·v / Σ w      (the centre sample's own weight is set to max(w) so it
//!                              cannot dominate with w = 1)
//! ```
//!
//! Cost is O(w·h·search_window²·patch_size²) per filtered plane — with the maximum
//! settings (35, 9) that is ~99 000 multiply-adds per sample. It is parallelised across
//! rows with rayon and is genuinely slow on large images; the UI must say so.
//!
//! # Unsharp mask
//!
//! ```text
//! blur = Gaussian(sigma = radius)
//! diff = in − blur
//! out  = in + amount · diff        where |diff| > threshold
//! out  = in                        otherwise
//! ```
//!
//! `amount` 1.0 = 100 %, `radius` is the Gaussian sigma in pixels, `threshold` is in
//! normalised sample units.

use crate::masks::MaskMap;
use do_raster::{Raster, Samples};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::settings::{BilateralDenoise, Denoise, NlMeansDenoise, UnsharpMask};
use rayon::prelude::*;

/// What a preprocessing step actually did, for the change summary.
#[derive(Debug, Clone, PartialEq)]
pub struct PreprocessReport {
    /// One-line description of the operation and its parameters.
    pub summary: String,
    /// Notes (e.g. "chroma filtering requested on a grayscale image: no chroma planes").
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------------------------------
// plane extraction
// ---------------------------------------------------------------------------------------

fn colour_channels(r: &Raster) -> usize {
    let c = r.channels as usize;
    if r.has_alpha() {
        c - 1
    } else {
        c
    }
}

fn to_norm_f32(r: &Raster) -> Vec<f32> {
    match &r.samples {
        Samples::U8(v) => v.iter().map(|&x| x as f32 / 255.0).collect(),
        Samples::U16(v) => v.iter().map(|&x| x as f32 / 65535.0).collect(),
        Samples::F32(v) => v.clone(),
    }
}

fn from_norm_f32(values: &[f32], template: &Raster) -> Raster {
    let samples = match &template.samples {
        Samples::U8(_) => Samples::U8(
            values
                .iter()
                .map(|&x| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
                .collect(),
        ),
        Samples::U16(_) => Samples::U16(
            values
                .iter()
                .map(|&x| (x.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16)
                .collect(),
        ),
        Samples::F32(_) => Samples::F32(values.to_vec()),
    };
    Raster {
        samples,
        ..template.clone()
    }
}

/// Planes to filter, in a decorrelated basis when the image is colour.
struct Planes {
    /// Y (or the single gray channel).
    luma: Vec<f32>,
    /// Cb, Cr — empty for grayscale.
    chroma: Vec<Vec<f32>>,
    /// True when a Y′CbCr decomposition was used.
    ycc: bool,
}

fn split(values: &[f32], channels: usize, colour: usize, px: usize) -> Planes {
    if colour >= 3 {
        let mut y = vec![0f32; px];
        let mut cb = vec![0f32; px];
        let mut cr = vec![0f32; px];
        for p in 0..px {
            let b = p * channels;
            let (r, g, bl) = (values[b], values[b + 1], values[b + 2]);
            let yv = 0.299 * r + 0.587 * g + 0.114 * bl;
            y[p] = yv;
            cb[p] = (bl - yv) / 1.772 + 0.5;
            cr[p] = (r - yv) / 1.402 + 0.5;
        }
        Planes {
            luma: y,
            chroma: vec![cb, cr],
            ycc: true,
        }
    } else {
        let mut y = vec![0f32; px];
        for p in 0..px {
            y[p] = values[p * channels];
        }
        Planes {
            luma: y,
            chroma: Vec::new(),
            ycc: false,
        }
    }
}

fn merge(planes: &Planes, values: &mut [f32], channels: usize, px: usize) {
    if planes.ycc {
        let (cb, cr) = (&planes.chroma[0], &planes.chroma[1]);
        for p in 0..px {
            let b = p * channels;
            let (yv, cbv, crv) = (planes.luma[p], cb[p] - 0.5, cr[p] - 0.5);
            values[b] = yv + 1.402 * crv;
            values[b + 2] = yv + 1.772 * cbv;
            values[b + 1] = yv - (0.114 * 1.772 * cbv + 0.299 * 1.402 * crv) / 0.587;
        }
    } else {
        for p in 0..px {
            values[p * channels] = planes.luma[p];
        }
    }
}

// ---------------------------------------------------------------------------------------
// filters
// ---------------------------------------------------------------------------------------

fn bilateral_plane(src: &[f32], w: usize, h: usize, p: &BilateralDenoise) -> Vec<f32> {
    let sigma_s = p.sigma_spatial.max(1e-3);
    let sigma_r = p.sigma_range.max(1e-4);
    let r = (2.0 * sigma_s).ceil() as isize;
    let inv2ss = 1.0 / (2.0 * sigma_s * sigma_s);
    let inv2sr = 1.0 / (2.0 * sigma_r * sigma_r);
    // Spatial weights precomputed once.
    let side = (2 * r + 1) as usize;
    let mut spatial = vec![0f32; side * side];
    for dy in -r..=r {
        for dx in -r..=r {
            let d2 = (dx * dx + dy * dy) as f32;
            spatial[((dy + r) as usize) * side + (dx + r) as usize] = (-d2 * inv2ss).exp();
        }
    }

    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let centre = src[y * w + x];
            let mut acc = 0f32;
            let mut wsum = 0f32;
            for dy in -r..=r {
                let sy = (y as isize + dy).clamp(0, h as isize - 1) as usize;
                for dx in -r..=r {
                    let sx = (x as isize + dx).clamp(0, w as isize - 1) as usize;
                    let v = src[sy * w + sx];
                    let dv = v - centre;
                    let ws = spatial[((dy + r) as usize) * side + (dx + r) as usize];
                    let wr = (-dv * dv * inv2sr).exp();
                    let weight = ws * wr;
                    acc += weight * v;
                    wsum += weight;
                }
            }
            *o = if wsum > 0.0 { acc / wsum } else { centre };
        }
    });
    out
}

fn nlmeans_plane(src: &[f32], w: usize, h: usize, p: &NlMeansDenoise) -> Vec<f32> {
    let half_patch = (p.patch_size.max(1) as isize) / 2;
    let half_search = (p.search_window.max(1) as isize) / 2;
    let h2 = p.strength.max(1e-4).powi(2);
    let patch_area = ((2 * half_patch + 1) * (2 * half_patch + 1)) as f32;

    let sample = |x: isize, y: isize| -> f32 {
        let sx = x.clamp(0, w as isize - 1) as usize;
        let sy = y.clamp(0, h as isize - 1) as usize;
        src[sy * w + sx]
    };

    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let y = y as isize;
        for (x, o) in row.iter_mut().enumerate() {
            let x = x as isize;
            let mut acc = 0f32;
            let mut wsum = 0f32;
            let mut wmax = 0f32;
            for sy in (y - half_search)..=(y + half_search) {
                for sx in (x - half_search)..=(x + half_search) {
                    if sx == x && sy == y {
                        continue;
                    }
                    let mut d2 = 0f32;
                    for py in -half_patch..=half_patch {
                        for px in -half_patch..=half_patch {
                            let a = sample(x + px, y + py);
                            let b = sample(sx + px, sy + py);
                            let d = a - b;
                            d2 += d * d;
                        }
                    }
                    d2 /= patch_area;
                    let weight = (-d2 / h2).exp();
                    if weight > wmax {
                        wmax = weight;
                    }
                    acc += weight * sample(sx, sy);
                    wsum += weight;
                }
            }
            // The centre pixel joins with the largest weight found, never with 1.0,
            // so a lone pixel is not simply copied back over itself.
            acc += wmax * sample(x, y);
            wsum += wmax;
            *o = if wsum > 0.0 { acc / wsum } else { sample(x, y) };
        }
    });
    out
}

fn gaussian_kernel(sigma: f32) -> Vec<f32> {
    let r = (3.0 * sigma).ceil().max(1.0) as isize;
    let mut k: Vec<f32> = (-r..=r)
        .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
        .collect();
    let sum: f32 = k.iter().sum();
    for v in k.iter_mut() {
        *v /= sum;
    }
    k
}

fn gaussian_blur_plane(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    let k = gaussian_kernel(sigma.max(1e-3));
    let r = (k.len() / 2) as isize;
    let mut tmp = vec![0f32; w * h];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let mut acc = 0f32;
            for (i, &kv) in k.iter().enumerate() {
                let sx = (x as isize + i as isize - r).clamp(0, w as isize - 1) as usize;
                acc += kv * src[y * w + sx];
            }
            *o = acc;
        }
    });
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let mut acc = 0f32;
            for (i, &kv) in k.iter().enumerate() {
                let sy = (y as isize + i as isize - r).clamp(0, h as isize - 1) as usize;
                acc += kv * tmp[sy * w + x];
            }
            *o = acc;
        }
    });
    out
}

fn unsharp_plane(src: &[f32], w: usize, h: usize, p: &UnsharpMask) -> Vec<f32> {
    let blur = gaussian_blur_plane(src, w, h, p.radius);
    src.iter()
        .zip(blur.iter())
        .map(|(&v, &b)| {
            let d = v - b;
            if d.abs() > p.threshold {
                v + p.amount * d
            } else {
                v
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// entry points
// ---------------------------------------------------------------------------------------

fn validate_bilateral(p: &BilateralDenoise) -> DoResult<()> {
    if !(0.5..=10.0).contains(&p.sigma_spatial) {
        return Err(range("denoise.sigma_spatial", p.sigma_spatial, "0.5–10 px"));
    }
    if !(0.01..=0.5).contains(&p.sigma_range) {
        return Err(range(
            "denoise.sigma_range",
            p.sigma_range,
            "0.01–0.5 normalised sample units",
        ));
    }
    if !p.luma && !p.chroma {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "bilateral denoise is on but neither luma nor chroma is selected",
        ));
    }
    Ok(())
}

fn validate_nlmeans(p: &NlMeansDenoise) -> DoResult<()> {
    if !(0.01..=0.5).contains(&p.strength) {
        return Err(range(
            "denoise.strength",
            p.strength,
            "0.01–0.5 normalised sample units",
        ));
    }
    if !(3..=9).contains(&p.patch_size) || p.patch_size.is_multiple_of(2) {
        return Err(range("denoise.patch_size", p.patch_size, "odd, 3–9"));
    }
    if !(7..=35).contains(&p.search_window) || p.search_window.is_multiple_of(2) {
        return Err(range("denoise.search_window", p.search_window, "odd, 7–35"));
    }
    if !p.luma && !p.chroma {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "non-local-means denoise is on but neither luma nor chroma is selected",
        ));
    }
    Ok(())
}

/// Validate an unsharp-mask configuration against its documented ranges.
pub fn validate_sharpen(p: &UnsharpMask) -> DoResult<()> {
    if !(0.0..=5.0).contains(&p.amount) {
        return Err(range("sharpen.amount", p.amount, "0–5 (1.0 = 100 %)"));
    }
    if !(0.1..=50.0).contains(&p.radius) {
        return Err(range(
            "sharpen.radius",
            p.radius,
            "0.1–50 px (Gaussian sigma)",
        ));
    }
    if !(0.0..=1.0).contains(&p.threshold) {
        return Err(range(
            "sharpen.threshold",
            p.threshold,
            "0–1 normalised sample units",
        ));
    }
    Ok(())
}

/// Validate a denoise configuration against its documented ranges.
pub fn validate_denoise(d: &Denoise) -> DoResult<()> {
    match d {
        Denoise::Off => Ok(()),
        Denoise::Bilateral(p) => validate_bilateral(p),
        Denoise::NlMeans(p) => validate_nlmeans(p),
    }
}

fn range(param: &str, value: impl std::fmt::Display, r: &str) -> DoError {
    DoError::new(
        ErrorCode::ParameterOutOfRange,
        format!("{param} = {value} is outside the valid range {r}"),
    )
}

/// Apply denoise. Returns the filtered raster and a report; `Denoise::Off` is a clone.
pub fn denoise(
    raster: &Raster,
    settings: &Denoise,
    mask: Option<&MaskMap>,
) -> DoResult<(Raster, Option<PreprocessReport>)> {
    let (luma, chroma) = match settings {
        Denoise::Off => return Ok((raster.clone(), None)),
        Denoise::Bilateral(p) => {
            validate_bilateral(p)?;
            (p.luma, p.chroma)
        }
        Denoise::NlMeans(p) => {
            validate_nlmeans(p)?;
            (p.luma, p.chroma)
        }
    };

    let channels = raster.channels as usize;
    let colour = colour_channels(raster);
    let px = raster.width as usize * raster.height as usize;
    let (w, h) = (raster.width as usize, raster.height as usize);
    let original = to_norm_f32(raster);
    let mut values = original.clone();
    let mut planes = split(&values, channels, colour, px);
    let mut notes = Vec::new();

    if !planes.ycc && chroma && !luma {
        notes.push(
            "chroma denoising was requested but this image has no chroma planes; nothing was filtered"
                .to_string(),
        );
    }
    if !planes.ycc && chroma && luma {
        notes.push("this image has no chroma planes; the chroma setting had no effect".to_string());
    }

    let run = |plane: &[f32]| -> Vec<f32> {
        match settings {
            Denoise::Bilateral(p) => bilateral_plane(plane, w, h, p),
            Denoise::NlMeans(p) => nlmeans_plane(plane, w, h, p),
            Denoise::Off => plane.to_vec(),
        }
    };

    if luma {
        planes.luma = run(&planes.luma);
    }
    if chroma && planes.ycc {
        planes.chroma = planes.chroma.iter().map(|p| run(p)).collect();
    }
    merge(&planes, &mut values, channels, px);

    if let Some(m) = mask {
        if m.width == raster.width && m.height == raster.height {
            m.blend(&original, &mut values, channels);
            notes.push("protection masks excluded regions from denoising".to_string());
        } else {
            return Err(DoError::internal(format!(
                "protection map is {}×{} but the image is {}×{}",
                m.width, m.height, raster.width, raster.height
            )));
        }
    }

    let summary = match settings {
        Denoise::Bilateral(p) => format!(
            "bilateral denoise (sigma_spatial {} px, sigma_range {}, {})",
            p.sigma_spatial,
            p.sigma_range,
            planes_label(luma, chroma, planes.ycc)
        ),
        Denoise::NlMeans(p) => format!(
            "non-local-means denoise (strength {}, patch {}, search {}, {})",
            p.strength,
            p.patch_size,
            p.search_window,
            planes_label(luma, chroma, planes.ycc)
        ),
        Denoise::Off => unreachable!(),
    };
    Ok((
        from_norm_f32(&values, raster),
        Some(PreprocessReport { summary, notes }),
    ))
}

fn planes_label(luma: bool, chroma: bool, ycc: bool) -> &'static str {
    if !ycc {
        return "single gray plane";
    }
    match (luma, chroma) {
        (true, true) => "luma and chroma",
        (true, false) => "luma only",
        (false, true) => "chroma only",
        (false, false) => "nothing selected",
    }
}

/// Apply an unsharp mask.
pub fn sharpen(
    raster: &Raster,
    settings: &UnsharpMask,
    mask: Option<&MaskMap>,
) -> DoResult<(Raster, PreprocessReport)> {
    validate_sharpen(settings)?;
    let channels = raster.channels as usize;
    let colour = colour_channels(raster);
    let px = raster.width as usize * raster.height as usize;
    let (w, h) = (raster.width as usize, raster.height as usize);
    let original = to_norm_f32(raster);
    let mut values = original.clone();
    let mut planes = split(&values, channels, colour, px);
    let mut notes = Vec::new();

    planes.luma = unsharp_plane(&planes.luma, w, h, settings);
    if !settings.luma_only && planes.ycc {
        planes.chroma = planes
            .chroma
            .iter()
            .map(|p| unsharp_plane(p, w, h, settings))
            .collect();
    } else if !settings.luma_only && !planes.ycc {
        notes.push("this image has no chroma planes to sharpen".to_string());
    }
    merge(&planes, &mut values, channels, px);

    if let Some(m) = mask {
        if m.width == raster.width && m.height == raster.height {
            m.blend(&original, &mut values, channels);
            notes.push("protection masks excluded regions from sharpening".to_string());
        } else {
            return Err(DoError::internal(format!(
                "protection map is {}×{} but the image is {}×{}",
                m.width, m.height, raster.width, raster.height
            )));
        }
    }

    let summary = format!(
        "unsharp mask (amount {}, radius {} px, threshold {}, {})",
        settings.amount,
        settings.radius,
        settings.threshold,
        if settings.luma_only {
            "luma only"
        } else {
            "all planes"
        }
    );
    Ok((
        from_norm_f32(&values, raster),
        PreprocessReport { summary, notes },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_raster::ColorInfo;
    use do_types::capability::{PixelModel, SamplePrecision};
    use do_types::inspect::AlphaMode;
    use do_types::settings::{MaskRegion, ProtectionMasks};

    fn noisy_gray(w: u32, h: u32) -> Raster {
        // Deterministic pseudo-noise around mid gray.
        let mut v = Vec::with_capacity((w * h) as usize);
        let mut state = 0x2545_F491u32;
        for _ in 0..(w * h) {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let n = ((state >> 24) as i32 - 128) / 4;
            v.push((128 + n).clamp(0, 255) as u8);
        }
        Raster::new(
            w,
            h,
            1,
            PixelModel::Gray,
            AlphaMode::None,
            SamplePrecision::Int8,
            Samples::U8(v),
            ColorInfo::default(),
        )
        .unwrap()
    }

    fn variance(r: &Raster) -> f64 {
        let Samples::U8(v) = &r.samples else { panic!() };
        let mean = v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
        v.iter().map(|&x| (x as f64 - mean).powi(2)).sum::<f64>() / v.len() as f64
    }

    #[test]
    fn denoise_off_is_a_verbatim_copy() {
        let src = noisy_gray(16, 16);
        let (out, report) = denoise(&src, &Denoise::Off, None).unwrap();
        assert_eq!(out.samples, src.samples);
        assert!(report.is_none());
    }

    #[test]
    fn bilateral_reduces_variance_and_reports_its_parameters() {
        let src = noisy_gray(48, 48);
        let d = Denoise::Bilateral(BilateralDenoise {
            sigma_spatial: 2.0,
            sigma_range: 0.2,
            luma: true,
            chroma: false,
        });
        let (out, report) = denoise(&src, &d, None).unwrap();
        assert!(variance(&out) < variance(&src));
        let r = report.unwrap();
        assert!(r.summary.contains("bilateral"), "{}", r.summary);
        assert!(r.summary.contains("2"), "{}", r.summary);
    }

    #[test]
    fn nlmeans_reduces_variance() {
        let src = noisy_gray(24, 24);
        let d = Denoise::NlMeans(NlMeansDenoise {
            strength: 0.1,
            patch_size: 3,
            search_window: 7,
            luma: true,
            chroma: false,
        });
        let (out, _) = denoise(&src, &d, None).unwrap();
        assert!(variance(&out) < variance(&src));
    }

    #[test]
    fn out_of_range_controls_are_rejected_not_clamped() {
        let bad = Denoise::Bilateral(BilateralDenoise {
            sigma_spatial: 99.0,
            sigma_range: 0.2,
            luma: true,
            chroma: false,
        });
        assert_eq!(
            validate_denoise(&bad).unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );
        let bad = Denoise::NlMeans(NlMeansDenoise {
            strength: 0.1,
            patch_size: 4,
            search_window: 7,
            luma: true,
            chroma: false,
        });
        assert_eq!(
            validate_denoise(&bad).unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );
        assert!(validate_sharpen(&UnsharpMask {
            amount: 9.0,
            radius: 1.0,
            threshold: 0.0,
            luma_only: true
        })
        .is_err());
    }

    #[test]
    fn ycc_round_trip_is_lossless_in_f32() {
        let px = 4usize;
        let values: Vec<f32> = vec![
            0.1, 0.2, 0.3, //
            0.9, 0.5, 0.1, //
            0.0, 0.0, 0.0, //
            1.0, 1.0, 1.0,
        ];
        let planes = split(&values, 3, 3, px);
        let mut back = values.clone();
        merge(&planes, &mut back, 3, px);
        for (a, b) in values.iter().zip(back.iter()) {
            assert!((a - b).abs() < 1e-5, "{a} vs {b}");
        }
    }

    #[test]
    fn sharpening_increases_local_contrast_and_threshold_suppresses_it() {
        // A step edge.
        let (w, h) = (16u32, 4u32);
        let mut v = Vec::new();
        for _ in 0..h {
            for x in 0..w {
                v.push(if x < w / 2 { 100u8 } else { 150u8 });
            }
        }
        let src = Raster::new(
            w,
            h,
            1,
            PixelModel::Gray,
            AlphaMode::None,
            SamplePrecision::Int8,
            Samples::U8(v),
            ColorInfo::default(),
        )
        .unwrap();
        let s = UnsharpMask {
            amount: 1.5,
            radius: 2.0,
            threshold: 0.0,
            luma_only: true,
        };
        let (out, _) = sharpen(&src, &s, None).unwrap();
        assert!(variance(&out) > variance(&src));

        // A threshold above the step's amplitude (50/255 ≈ 0.196) leaves it alone.
        let s2 = UnsharpMask {
            threshold: 0.5,
            ..s
        };
        let (out2, _) = sharpen(&src, &s2, None).unwrap();
        assert_eq!(out2.samples, src.samples);
    }

    #[test]
    fn protection_masks_keep_denoise_out_of_the_region() {
        let src = noisy_gray(32, 32);
        let masks = ProtectionMasks {
            regions: vec![MaskRegion {
                id: "a".into(),
                name: "keep".into(),
                points: vec![[0.0, 0.0], [16.0, 0.0], [16.0, 32.0], [0.0, 32.0]],
                feather_px: 0.0,
                strength: 1.0,
                enabled: true,
            }],
            invert: false,
        };
        let map = crate::masks::build(&masks, 32, 32).unwrap();
        let d = Denoise::Bilateral(BilateralDenoise {
            sigma_spatial: 2.0,
            sigma_range: 0.3,
            luma: true,
            chroma: false,
        });
        let (out, report) = denoise(&src, &d, Some(&map)).unwrap();
        let (Samples::U8(a), Samples::U8(b)) = (&src.samples, &out.samples) else {
            panic!()
        };
        for y in 0..32usize {
            for x in 0..16usize {
                assert_eq!(a[y * 32 + x], b[y * 32 + x], "protected pixel changed");
            }
        }
        let changed = (0..32usize)
            .flat_map(|y| (16..32usize).map(move |x| y * 32 + x))
            .filter(|&i| a[i] != b[i])
            .count();
        assert!(
            changed > 0,
            "the unprotected half must actually be filtered"
        );
        assert!(report
            .unwrap()
            .notes
            .iter()
            .any(|n| n.contains("protection masks")));
    }
}
