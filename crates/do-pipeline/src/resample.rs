//! Resampling through libvips, with the kernel names the engine really implements.
//!
//! # Kernel mapping
//!
//! | [`ResampleKernel`] | libvips | notes |
//! |---|---|---|
//! | `Nearest` | `resize kernel=nearest` | |
//! | `Box` | `shrink` | area averaging; **downscale only** — libvips has no box *upscale* |
//! | `Bilinear` | `resize kernel=linear` | |
//! | `CatmullRom` | `resize kernel=cubic` | libvips `cubic` is Catmull-Rom (B=0, C=0.5) |
//! | `MitchellNetravali` | `resize kernel=mitchell` | B=C=1/3 |
//! | `Lanczos2` | `resize kernel=lanczos2` | |
//! | `Lanczos3` | `resize kernel=lanczos3` | libvips default |
//! | `MagicKernelSharp2013` | `resize kernel=mks2013` | present only in libvips ≥ 8.16 |
//! | `MagicKernelSharp2021` | `resize kernel=mks2021` | present only in libvips ≥ 8.16 |
//!
//! An unknown kernel name is **not** substituted: libvips rejects it and the error
//! surfaces as [`ErrorCode::ParameterOutOfRange`].
//!
//! # Precision and alpha
//!
//! Resampling always runs on `float` bands so an 8-bit source is not filtered at 8-bit
//! precision, and the result is written back at the raster's own sample format. When the
//! raster has alpha and `premultiply` is set, colour channels are multiplied by alpha
//! before filtering and divided again afterwards, which is what stops colour bleeding out
//! of transparent regions. Fully transparent output pixels keep colour 0 — the original
//! hidden RGB cannot survive a filter that mixes it with its neighbours, which is exactly
//! why the sample-lossless contract refuses resizing at all.

use crate::geometry::ResizePlan;
use do_raster::{Raster, Samples};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::geometry::ResampleKernel;
use do_vips::ffi::BandFormat;
use do_vips::{Arg, Image, Vips};

/// libvips kernel nickname for a kernel that `resize` implements, or `None` for `Box`
/// (which is `shrink`, a different operation).
pub fn vips_kernel(k: ResampleKernel) -> Option<&'static str> {
    Some(match k {
        ResampleKernel::Nearest => "nearest",
        ResampleKernel::Box => return None,
        ResampleKernel::Bilinear => "linear",
        ResampleKernel::CatmullRom => "cubic",
        ResampleKernel::MitchellNetravali => "mitchell",
        ResampleKernel::Lanczos2 => "lanczos2",
        ResampleKernel::Lanczos3 => "lanczos3",
        ResampleKernel::MagicKernelSharp2013 => "mks2013",
        ResampleKernel::MagicKernelSharp2021 => "mks2021",
    })
}

/// Display name used in the change summary.
pub fn kernel_label(k: ResampleKernel) -> &'static str {
    match k {
        ResampleKernel::Nearest => "nearest neighbour",
        ResampleKernel::Box => "box / area average",
        ResampleKernel::Bilinear => "bilinear",
        ResampleKernel::CatmullRom => "bicubic Catmull-Rom",
        ResampleKernel::MitchellNetravali => "bicubic Mitchell-Netravali",
        ResampleKernel::Lanczos2 => "Lanczos2",
        ResampleKernel::Lanczos3 => "Lanczos3",
        ResampleKernel::MagicKernelSharp2013 => "Magic Kernel Sharp 2013",
        ResampleKernel::MagicKernelSharp2021 => "Magic Kernel Sharp 2021",
    }
}

fn to_f32_planar(raster: &Raster) -> Vec<f32> {
    match &raster.samples {
        Samples::U8(v) => v.iter().map(|&x| x as f32 / 255.0).collect(),
        Samples::U16(v) => v.iter().map(|&x| x as f32 / 65535.0).collect(),
        Samples::F32(v) => v.clone(),
    }
}

fn from_f32(values: &[f32], template: &Raster, width: u32, height: u32) -> Raster {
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
        width,
        height,
        samples,
        ..template.clone()
    }
}

fn premultiply(values: &mut [f32], channels: usize) {
    let colour = channels - 1;
    for px in values.chunks_exact_mut(channels) {
        let a = px[colour];
        for c in px.iter_mut().take(colour) {
            *c *= a;
        }
    }
}

fn unpremultiply(values: &mut [f32], channels: usize) {
    let colour = channels - 1;
    for px in values.chunks_exact_mut(channels) {
        let a = px[colour];
        if a > 0.0 {
            for c in px.iter_mut().take(colour) {
                *c /= a;
            }
        } else {
            for c in px.iter_mut().take(colour) {
                *c = 0.0;
            }
        }
    }
}

fn image_dims(img: &Image) -> (u32, u32) {
    (img.width().max(0) as u32, img.height().max(0) as u32)
}

fn run_resize(
    img: &Image,
    kernel: ResampleKernel,
    src: (u32, u32),
    target: (u32, u32),
) -> DoResult<Image> {
    let (sw, sh) = (src.0 as f64, src.1 as f64);
    let (tw, th) = (target.0 as f64, target.1 as f64);

    if kernel == ResampleKernel::Box {
        if target.0 > src.0 || target.1 > src.1 {
            return Err(DoError::new(
                ErrorCode::UnsupportedByEngine,
                "box / area averaging cannot enlarge an image",
            )
            .with_detail("libvips implements box averaging as `shrink`, a reduction only")
            .with_suggestion("Choose bilinear, bicubic or Lanczos3 for enlargement"));
        }
        return img.op(
            "shrink",
            &[
                ("hshrink", Arg::Double(sw / tw)),
                ("vshrink", Arg::Double(sh / th)),
            ],
            "",
        );
    }

    let nick = vips_kernel(kernel).expect("Box handled above");
    let attempt = |sx: f64, sy: f64| -> DoResult<Image> {
        img.op(
            "resize",
            &[("scale", Arg::Double(sx)), ("vscale", Arg::Double(sy))],
            &format!("kernel={nick}"),
        )
    };

    let out = attempt(tw / sw, th / sh)?;
    if image_dims(&out) == target {
        return Ok(out);
    }
    // libvips rounds the output size itself; nudge the scale so the result is never
    // *smaller* than asked for, then trim the surplus exactly.
    let out = attempt((tw + 0.49) / sw, (th + 0.49) / sh)?;
    let (ow, oh) = image_dims(&out);
    if ow < target.0 || oh < target.1 {
        return Err(DoError::internal(format!(
            "libvips produced {ow}×{oh} for a {}×{} target",
            target.0, target.1
        )));
    }
    if (ow, oh) == target {
        return Ok(out);
    }
    out.op(
        "crop",
        &[
            ("left", Arg::Int(0)),
            ("top", Arg::Int(0)),
            ("width", Arg::Int(target.0 as i32)),
            ("height", Arg::Int(target.1 as i32)),
        ],
        "",
    )
}

/// Resample a raster to the plan's target size and apply the plan's post-crop.
///
/// `premultiply_alpha` is ignored when the raster has no alpha channel.
pub fn resize_raster(
    vips: &'static Vips,
    raster: &Raster,
    plan: &ResizePlan,
    kernel: ResampleKernel,
    premultiply_alpha: bool,
) -> DoResult<Raster> {
    if plan.identity && plan.crop_after.is_none() {
        return Ok(raster.clone());
    }

    let channels = raster.channels as usize;
    let mut values = to_f32_planar(raster);
    let use_pm = premultiply_alpha && raster.has_alpha();
    if use_pm {
        premultiply(&mut values, channels);
    }

    let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_ne_bytes()).collect();
    let img = vips.image_from_memory(
        &bytes,
        raster.width as i32,
        raster.height as i32,
        channels as i32,
        BandFormat::Float,
    )?;

    let resized = if plan.target_width == raster.width && plan.target_height == raster.height {
        img
    } else {
        run_resize(
            &img,
            kernel,
            (raster.width, raster.height),
            (plan.target_width, plan.target_height),
        )?
    };

    let raw = resized.to_memory()?;
    let (rw, rh) = image_dims(&resized);
    let expected = rw as usize * rh as usize * channels * 4;
    if raw.len() != expected {
        return Err(DoError::internal(format!(
            "libvips returned {} bytes, expected {expected}",
            raw.len()
        )));
    }
    let mut out: Vec<f32> = raw
        .chunks_exact(4)
        .map(|c| f32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    if use_pm {
        unpremultiply(&mut out, channels);
    }

    let resampled = from_f32(&out, raster, rw, rh);
    match plan.crop_after {
        Some(rect) => crate::geometry::apply_crop(&resampled, rect),
        None => Ok(resampled),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_raster::ColorInfo;
    use do_types::capability::{PixelModel, SamplePrecision};
    use do_types::geometry::RoundingPolicy;
    use do_types::inspect::AlphaMode;

    fn vips() -> &'static Vips {
        let dir = do_vips::default_native_bin_dir().expect("DO_NATIVE_DIR");
        Vips::load(&dir).expect("libvips loads")
    }

    fn gradient(w: u32, h: u32) -> Raster {
        let mut v = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                v.push((x * 255 / w.max(1)) as u8);
                v.push((y * 255 / h.max(1)) as u8);
                v.push(128);
            }
        }
        Raster::new(
            w,
            h,
            3,
            PixelModel::Rgb,
            AlphaMode::None,
            SamplePrecision::Int8,
            Samples::U8(v),
            ColorInfo::default(),
        )
        .unwrap()
    }

    fn plan(w: u32, h: u32) -> ResizePlan {
        ResizePlan {
            target_width: w,
            target_height: h,
            crop_after: None,
            identity: false,
            upscales: false,
        }
    }

    #[test]
    fn every_named_kernel_hits_the_exact_target_size() {
        let v = vips();
        let src = gradient(64, 40);
        for k in [
            ResampleKernel::Nearest,
            ResampleKernel::Box,
            ResampleKernel::Bilinear,
            ResampleKernel::CatmullRom,
            ResampleKernel::MitchellNetravali,
            ResampleKernel::Lanczos2,
            ResampleKernel::Lanczos3,
            ResampleKernel::MagicKernelSharp2013,
            ResampleKernel::MagicKernelSharp2021,
        ] {
            let out = resize_raster(v, &src, &plan(31, 17), k, false);
            match out {
                Ok(r) => {
                    assert_eq!((r.width, r.height), (31, 17), "{k:?}");
                    assert_eq!(r.samples.len(), 31 * 17 * 3, "{k:?}");
                }
                Err(e) => panic!("{k:?} is listed but this libvips rejected it: {e:?}"),
            }
        }
    }

    #[test]
    fn box_refuses_to_enlarge_instead_of_substituting_a_kernel() {
        let v = vips();
        let src = gradient(16, 16);
        let err = resize_raster(v, &src, &plan(32, 32), ResampleKernel::Box, false).unwrap_err();
        assert_eq!(err.code, ErrorCode::UnsupportedByEngine);
    }

    #[test]
    fn identity_plan_returns_the_samples_untouched() {
        let v = vips();
        let src = gradient(9, 7);
        let p = crate::geometry::plan_resize(
            &do_types::geometry::ResizeMode::None,
            RoundingPolicy::Nearest,
            false,
            9,
            7,
        )
        .unwrap();
        let out = resize_raster(v, &src, &p, ResampleKernel::Lanczos3, true).unwrap();
        assert_eq!(out.samples, src.samples);
    }

    #[test]
    fn premultiplied_filtering_does_not_bleed_colour_out_of_transparency() {
        let v = vips();
        // Left half: opaque red. Right half: fully transparent bright green.
        let (w, h) = (8u32, 4u32);
        let mut data = Vec::new();
        for _ in 0..h {
            for x in 0..w {
                if x < w / 2 {
                    data.extend_from_slice(&[255, 0, 0, 255]);
                } else {
                    data.extend_from_slice(&[0, 255, 0, 0]);
                }
            }
        }
        let src = Raster::new(
            w,
            h,
            4,
            PixelModel::Rgba,
            AlphaMode::Straight,
            SamplePrecision::Int8,
            Samples::U8(data),
            ColorInfo::default(),
        )
        .unwrap();

        let pm = resize_raster(v, &src, &plan(4, 2), ResampleKernel::Lanczos3, true).unwrap();
        let straight =
            resize_raster(v, &src, &plan(4, 2), ResampleKernel::Lanczos3, false).unwrap();
        let (Samples::U8(a), Samples::U8(b)) = (&pm.samples, &straight.samples) else {
            panic!("u8 expected");
        };
        // In the straight-alpha result the hidden green leaks into partially transparent
        // pixels; premultiplied filtering keeps green far lower there.
        let green_pm: u32 = a.chunks_exact(4).map(|p| p[1] as u32).sum();
        let green_straight: u32 = b.chunks_exact(4).map(|p| p[1] as u32).sum();
        assert!(
            green_pm < green_straight,
            "premultiplied {green_pm} should carry less bled green than straight {green_straight}"
        );
    }

    #[test]
    fn fill_and_crop_plan_applies_the_post_crop() {
        let v = vips();
        let src = gradient(200, 100);
        let p = crate::geometry::plan_resize(
            &do_types::geometry::ResizeMode::FillAndCrop {
                width: 50,
                height: 50,
                anchor: do_types::geometry::CropAnchor::Center,
            },
            RoundingPolicy::Nearest,
            false,
            200,
            100,
        )
        .unwrap();
        let out = resize_raster(v, &src, &p, ResampleKernel::Lanczos3, false).unwrap();
        assert_eq!((out.width, out.height), (50, 50));
    }
}
