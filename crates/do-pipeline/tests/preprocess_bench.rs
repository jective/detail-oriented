//! Throughput measurement for the preprocessing filters (brief §7: "measured cost").
//!
//! This is a measurement, not a performance assertion: it runs each filter once on a
//! 1024×1024 RGB8 noisy raster and prints wall time. Run it in release mode so the numbers
//! describe the shipped code path:
//!
//! ```text
//! cargo test -p do-pipeline --release --test preprocess_bench -- --nocapture
//! ```
//!
//! The only assertions are that every filter completes and changes the image.

use do_pipeline::preprocess::{denoise, sharpen};
use do_raster::{ColorInfo, Raster, Samples};
use do_types::capability::{PixelModel, SamplePrecision};
use do_types::inspect::AlphaMode;
use do_types::settings::{BilateralDenoise, Denoise, NlMeansDenoise, UnsharpMask};
use std::time::Instant;

fn noisy_rgb(w: u32, h: u32) -> Raster {
    // Deterministic pseudo-random texture over a gradient (xorshift), so the run is repeatable.
    let mut state: u32 = 0x9E37_79B9;
    let mut px = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            for c in 0..3u32 {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let noise = (state % 41) as i32 - 20;
                let base = ((x * (c + 1) + y) % 256) as i32;
                px.push((base + noise).clamp(0, 255) as u8);
            }
        }
    }
    Raster::new(
        w,
        h,
        3,
        PixelModel::Rgb,
        AlphaMode::None,
        SamplePrecision::Int8,
        Samples::U8(px),
        ColorInfo::default(),
    )
    .unwrap()
}

fn differs(a: &Raster, b: &Raster) -> bool {
    a.samples != b.samples
}

#[test]
fn measure_denoise_and_sharpen_on_a_megapixel() {
    let src = noisy_rgb(1024, 1024);
    let profile = if cfg!(debug_assertions) {
        "debug (unoptimised workspace crates)"
    } else {
        "release"
    };
    println!("preprocess throughput, 1024x1024 RGB8, profile = {profile}");

    let bilateral = Denoise::Bilateral(BilateralDenoise {
        sigma_spatial: 2.0,
        sigma_range: 0.1,
        luma: true,
        chroma: true,
    });
    let t = Instant::now();
    let (out, report) = denoise(&src, &bilateral, None).expect("bilateral");
    let bilateral_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert!(differs(&src, &out));
    println!(
        "bilateral sigma_spatial=2.0 sigma_range=0.1 luma+chroma: {bilateral_ms:.0} ms — {}",
        report.map(|r| r.summary).unwrap_or_default()
    );

    let nlm = Denoise::NlMeans(NlMeansDenoise {
        strength: 0.1,
        patch_size: 5,
        search_window: 11,
        luma: true,
        chroma: false,
    });
    let t = Instant::now();
    let (out, report) = denoise(&src, &nlm, None).expect("nlmeans");
    let nlm_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert!(differs(&src, &out));
    println!(
        "non-local means strength=0.1 patch=5 search=11 luma only: {nlm_ms:.0} ms — {}",
        report.map(|r| r.summary).unwrap_or_default()
    );

    let usm = UnsharpMask {
        amount: 1.0,
        radius: 1.5,
        threshold: 0.0,
        luma_only: true,
    };
    let t = Instant::now();
    let (out, report) = sharpen(&src, &usm, None).expect("usm");
    let usm_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert!(differs(&src, &out));
    println!(
        "unsharp mask amount=1.0 radius=1.5 threshold=0 luma: {usm_ms:.0} ms — {}",
        report.summary
    );
}
