//! Tests for [`crate::measure`], run against the **real** libjxl reference tools in
//! `native/<triple>/bin`.
//!
//! Nothing here mocks a score. The lossy image pairs are made with the `image` crate's
//! JPEG codec (a dev-dependency, never on a production path) purely so a test can produce
//! two genuinely different encodes of a real fixture without depending on `do-codecs`.
//!
//! The tools are required, not optional: a bundle that is missing makes these tests fail
//! loudly rather than pass silently.

use super::*;
use do_types::metrics::{
    AnalysisExtent, ComparisonBasis, CompositeBackground, DifferenceMapKind, MetricId,
    MetricsBuffers, MetricsRequest, SdrPathStatus,
};
use do_types::preview::{PixelBufferDesc, SampleFormat};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

// ---------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------

fn workspace_root() -> PathBuf {
    // crates/do-metrics -> crates -> workspace root
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("the crate lives two levels below the workspace root")
        .to_path_buf()
}

/// The `bin/` directory of the native bundle for this host.
fn native_bin() -> PathBuf {
    let triple = if cfg!(windows) {
        "win-x64"
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "mac-arm64"
        } else {
            "mac-x64"
        }
    } else {
        "linux-x64"
    };
    let dir = workspace_root().join("native").join(triple).join("bin");
    assert!(
        dir.is_dir(),
        "the native bundle is missing at {}; run scripts/fetch-native.ps1",
        dir.display()
    );
    dir
}

fn fixture(name: &str) -> PathBuf {
    let p = workspace_root()
        .join("fixtures")
        .join("generated")
        .join(name);
    assert!(p.is_file(), "fixture missing: {}", p.display());
    p
}

/// An RGBA8 image in memory, the shape every buffer in these tests has.
#[derive(Clone)]
struct Img {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

fn load_fixture(name: &str) -> Img {
    let bytes = std::fs::read(fixture(name)).unwrap();
    let (w, h, px) = crate::pngio::read_rgba8(&bytes).unwrap();
    Img { w, h, px }
}

/// Encode the RGB of `src` as JPEG at `quality`, decode it back, and re-attach `src`'s
/// alpha unchanged. Real quantisation of real pixels, from a codec that is not the app's.
fn jpeg_roundtrip(src: &Img, quality: u8) -> Img {
    // Absolute paths: this crate has its own `image` module, and `use super::*` would make
    // a bare `image::…` ambiguous.
    use ::image::codecs::jpeg::JpegEncoder;
    use ::image::ImageEncoder;

    let rgb: Vec<u8> = src
        .px
        .chunks_exact(4)
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, quality)
        .write_image(&rgb, src.w, src.h, ::image::ExtendedColorType::Rgb8)
        .expect("the test JPEG encoder");
    let decoded = ::image::load_from_memory_with_format(&jpeg, ::image::ImageFormat::Jpeg)
        .expect("the test JPEG decoder")
        .to_rgb8();
    assert_eq!((decoded.width(), decoded.height()), (src.w, src.h));

    let px = decoded
        .as_raw()
        .chunks_exact(3)
        .zip(src.px.chunks_exact(4))
        .flat_map(|(rgb, orig)| [rgb[0], rgb[1], rgb[2], orig[3]])
        .collect();
    Img {
        w: src.w,
        h: src.h,
        px,
    }
}

/// A scratch directory plus the buffers written into it.
struct Bench {
    dir: tempfile::TempDir,
}

impl Bench {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn scratch(&self) -> &Path {
        self.dir.path()
    }

    /// Write an RGBA8 buffer into scratch and describe it the way a preview would.
    fn put(&self, name: &str, img: &Img) -> PixelBufferDesc {
        let handle = format!("preview/{name}.rgba");
        let path = self.dir.path().join("preview");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join(format!("{name}.rgba")), &img.px).unwrap();
        PixelBufferDesc {
            handle,
            width: img.w,
            height: img.h,
            channels: 4,
            format: SampleFormat::U8,
            stride: img.w * 4,
            premultiplied: false,
            interpretation: "srgb8-display".into(),
        }
    }

    fn buffers(&self, output: &Img, reference: &Img, original: &Img) -> MetricsBuffers {
        MetricsBuffers {
            output_display: self.put("output", output),
            reference_display: self.put("reference", reference),
            original_display: self.put("original", original),
            sdr_path: SdrPathStatus::Sdr,
            region_rect: None,
        }
    }
}

/// Unique request ids so concurrently running tests never share a scratch subdirectory.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn request(
    metrics: &[MetricId],
    extent: AnalysisExtent,
    bg: CompositeBackground,
) -> MetricsRequest {
    MetricsRequest {
        request_id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        item_id: "item".into(),
        cache_key: "cache-key-under-test".into(),
        basis: ComparisonBasis::CompressionOnly,
        extent,
        metrics: metrics.to_vec(),
        background: bg,
        difference_maps: Vec::new(),
        buffers: None,
        map_amplification: None,
    }
}

fn all_three() -> Vec<MetricId> {
    vec![MetricId::Ssimulacra2, MetricId::Butteraugli, MetricId::Psnr]
}

fn value(r: &MetricsResult, m: MetricId) -> f64 {
    r.scores
        .iter()
        .find(|s| s.metric == m)
        .unwrap_or_else(|| panic!("{m:?} was not measured: {:?}", r.scores))
        .value
}

fn never() -> impl Fn() -> bool {
    || false
}

fn measure_here(
    b: &Bench,
    req: &MetricsRequest,
    inputs: &MetricsBuffers,
) -> DoResult<MetricsResult> {
    measure_with(&native_bin(), b.scratch(), req, inputs, &never())
}

// ---------------------------------------------------------------------------------------
// The tools agree with their own documented extremes
// ---------------------------------------------------------------------------------------

/// Identical buffers must produce the tools' documented maxima, not something close to
/// them. `ssimulacra2`'s usage text defines 100 as mathematically lossless and
/// `butteraugli_main` reports 0 for no difference; both were confirmed at the shell.
#[test]
fn identical_images_score_the_documented_maximum() {
    let img = load_fixture("photo_synthetic_1024x768.png");
    let b = Bench::new();
    let inputs = b.buffers(&img, &img, &img);
    let req = request(
        &all_three(),
        AnalysisExtent::FullImage,
        CompositeBackground::Black,
    );
    let r = measure_here(&b, &req, &inputs).unwrap();

    assert_eq!(
        value(&r, MetricId::Ssimulacra2),
        crate::tools::SSIMULACRA2_MAX
    );
    assert_eq!(value(&r, MetricId::Butteraugli), 0.0);
    assert_eq!(value(&r, MetricId::Psnr), crate::psnr::Psnr::CAP_DB);

    // Each of the three must say, in its own note, why it is at an extreme.
    for m in all_three() {
        let s = r.scores.iter().find(|s| s.metric == m).unwrap();
        assert!(s.note.is_some(), "{m:?} reported an extreme with no note");
    }
    // The Butteraugli 3-norm is reported alongside the maximum.
    let ba = r
        .scores
        .iter()
        .find(|s| s.metric == MetricId::Butteraugli)
        .unwrap();
    assert_eq!(ba.secondary, Some(0.0));
}

/// Score directions must be the exact tokens the target search reads. A drift here
/// silently inverts every quality floor.
#[test]
fn every_score_carries_a_machine_readable_direction_and_a_probed_version() {
    let img = load_fixture("gradient_rgb16_1024x64.png");
    let b = Bench::new();
    let inputs = b.buffers(&img, &img, &img);
    let req = request(
        &all_three(),
        AnalysisExtent::FullImage,
        CompositeBackground::Black,
    );
    let r = measure_here(&b, &req, &inputs).unwrap();

    for s in &r.scores {
        assert!(
            s.direction == crate::HIGHER_IS_BETTER || s.direction == crate::LOWER_IS_BETTER,
            "{:?} has direction {:?}",
            s.metric,
            s.direction
        );
        assert!(!s.convention.is_empty());
        assert!(s.convention.contains("composited on"), "{}", s.convention);
        assert_eq!(s.extent, AnalysisExtent::FullImage);
    }
    assert_eq!(
        r.scores
            .iter()
            .find(|s| s.metric == MetricId::Butteraugli)
            .unwrap()
            .direction,
        crate::LOWER_IS_BETTER
    );

    // The engine version is probed from the bundle, never a literal in the source.
    for s in &r.scores {
        if matches!(s.metric, MetricId::Ssimulacra2 | MetricId::Butteraugli) {
            assert!(
                s.engine_version.starts_with("libjxl "),
                "unprobed version: {}",
                s.engine_version
            );
            assert!(
                s.engine_version.contains("0.12"),
                "the bundled tools are libjxl 0.12.0: {}",
                s.engine_version
            );
        }
    }
}

// ---------------------------------------------------------------------------------------
// Ordering: a worse encode must score worse on every metric
// ---------------------------------------------------------------------------------------

fn ordering_case(fixture_name: &str) {
    let original = load_fixture(fixture_name);
    let bad = jpeg_roundtrip(&original, 30);
    let good = jpeg_roundtrip(&original, 95);
    let b = Bench::new();

    let measure_one = |out: &Img| {
        let inputs = b.buffers(out, &original, &original);
        let req = request(
            &all_three(),
            AnalysisExtent::FullImage,
            CompositeBackground::Black,
        );
        measure_here(&b, &req, &inputs).unwrap()
    };
    let low = measure_one(&bad);
    let high = measure_one(&good);

    assert!(
        value(&high, MetricId::Ssimulacra2) > value(&low, MetricId::Ssimulacra2),
        "{fixture_name}: SSIMULACRA2 q95 {} must beat q30 {}",
        value(&high, MetricId::Ssimulacra2),
        value(&low, MetricId::Ssimulacra2)
    );
    assert!(
        value(&high, MetricId::Butteraugli) < value(&low, MetricId::Butteraugli),
        "{fixture_name}: Butteraugli q95 {} must be below q30 {}",
        value(&high, MetricId::Butteraugli),
        value(&low, MetricId::Butteraugli)
    );
    assert!(
        value(&high, MetricId::Psnr) > value(&low, MetricId::Psnr),
        "{fixture_name}: PSNR q95 {} must beat q30 {}",
        value(&high, MetricId::Psnr),
        value(&low, MetricId::Psnr)
    );
    // Neither is at an extreme: these are real lossy encodes.
    assert!(value(&high, MetricId::Ssimulacra2) < crate::tools::SSIMULACRA2_MAX);
    assert!(value(&low, MetricId::Butteraugli) > 0.0);
}

#[test]
fn a_worse_jpeg_scores_worse_on_synthetic_noise() {
    ordering_case("noise_rgb_512.png");
}

#[test]
fn a_worse_jpeg_scores_worse_on_a_synthetic_photograph() {
    ordering_case("photo_synthetic_1024x768.png");
}

/// PSNR's components must be internally consistent: the pooled RGB figure is reported as
/// the value, and the per-channel and luma figures accompany it.
#[test]
fn psnr_reports_components_and_pools_rgb_as_its_value() {
    let original = load_fixture("photo_synthetic_1024x768.png");
    let out = jpeg_roundtrip(&original, 60);
    let b = Bench::new();
    let inputs = b.buffers(&out, &original, &original);
    let req = request(
        &[MetricId::Psnr],
        AnalysisExtent::FullImage,
        CompositeBackground::Black,
    );
    let r = measure_here(&b, &req, &inputs).unwrap();
    let s = &r.scores[0];
    let comp = |n: &str| s.components.iter().find(|c| c.name == n).unwrap().value;
    assert_eq!(comp("rgb"), s.value);
    for n in ["R", "G", "B", "luma"] {
        assert!(comp(n) > 0.0 && comp(n) < 100.0, "{n} = {}", comp(n));
    }
    assert!(s.note.is_none(), "a normal PSNR needs no qualification");
}

// ---------------------------------------------------------------------------------------
// Alpha
// ---------------------------------------------------------------------------------------

/// The compositing background is part of the measurement, not an implementation detail:
/// the same pair of RGBA buffers scores differently on black and on white. Measured on
/// this corpus, the alpha-gradient fixture with a q50 JPEG distortion scores about 83 on
/// black and about 84 on white.
#[test]
fn the_compositing_background_changes_the_score_for_a_transparent_image() {
    let original = load_fixture("rgba_alpha_gradient_256.png");
    assert!(
        original.px.chunks_exact(4).any(|p| p[3] != 255),
        "this fixture is supposed to have transparency"
    );
    let out = jpeg_roundtrip(&original, 50);
    let b = Bench::new();
    let inputs = b.buffers(&out, &original, &original);

    let on = |bg: CompositeBackground| {
        let req = request(&[MetricId::Ssimulacra2], AnalysisExtent::FullImage, bg);
        measure_here(&b, &req, &inputs).unwrap()
    };
    let black = on(CompositeBackground::Black);
    let white = on(CompositeBackground::White);
    let custom = on(CompositeBackground::Custom { rgb: [128, 0, 0] });

    let vb = value(&black, MetricId::Ssimulacra2);
    let vw = value(&white, MetricId::Ssimulacra2);
    let vc = value(&custom, MetricId::Ssimulacra2);
    assert!(
        (vb - vw).abs() > 0.1,
        "the background made no difference: black {vb}, white {vw}"
    );
    assert!(vc.is_finite());

    // And each result says which background produced it.
    assert!(
        black.notes.iter().any(|n| n.contains("on black")),
        "{:?}",
        black.notes
    );
    assert!(
        white.notes.iter().any(|n| n.contains("on white")),
        "{:?}",
        white.notes
    );
    assert!(
        black.scores[0].convention.contains("composited on black"),
        "{}",
        black.scores[0].convention
    );
}

/// An opaque image says so, rather than implying the background mattered.
#[test]
fn an_opaque_image_records_that_the_background_was_irrelevant() {
    let img = load_fixture("photo_synthetic_1024x768.png");
    let b = Bench::new();
    let inputs = b.buffers(&jpeg_roundtrip(&img, 80), &img, &img);
    let req = request(
        &[MetricId::Psnr],
        AnalysisExtent::FullImage,
        CompositeBackground::White,
    );
    let r = measure_here(&b, &req, &inputs).unwrap();
    assert!(
        r.notes.iter().any(|n| n.contains("made no difference")),
        "{:?}",
        r.notes
    );
}

/// The alpha difference view is computed from the alpha planes, before compositing — it is
/// the one view that survives flattening.
#[test]
fn the_alpha_difference_view_is_taken_before_compositing() {
    let original = load_fixture("rgba_alpha_gradient_256.png");
    // Flatten the alpha of the output only: an encoder that dropped transparency.
    let mut flattened = original.clone();
    for p in flattened.px.chunks_exact_mut(4) {
        p[3] = 255;
    }
    let b = Bench::new();
    let inputs = b.buffers(&flattened, &original, &original);
    let mut req = request(&[], AnalysisExtent::FullImage, CompositeBackground::Black);
    req.difference_maps = vec![DifferenceMapKind::Alpha];
    let r = measure_here(&b, &req, &inputs).unwrap();

    let m = r
        .maps
        .iter()
        .find(|m| m.kind == DifferenceMapKind::Alpha)
        .expect("an alpha map");
    assert_eq!(m.display.width, original.w);
    assert_eq!(m.amplification, 1.0);
    assert!(
        m.colouring.contains("not a perceptual metric"),
        "{}",
        m.colouring
    );
    // Somewhere in the gradient the alpha changed, so the view is not blank.
    let bytes = std::fs::read(b.scratch().join(&m.display.handle)).unwrap();
    assert!(
        bytes.chunks_exact(4).any(|p| p[0] > 0),
        "the alpha difference view is entirely black"
    );
}

// ---------------------------------------------------------------------------------------
// Extent
// ---------------------------------------------------------------------------------------

/// A crop score must be labelled as one — in `extent`, in `scope` and in `convention` —
/// so it can never be read as a full-image score. The crop also genuinely scores
/// differently from the whole image.
#[test]
fn a_crop_is_labelled_as_a_crop_everywhere_it_is_reported() {
    let original = load_fixture("photo_synthetic_1024x768.png");
    let out = jpeg_roundtrip(&original, 40);
    let b = Bench::new();
    let inputs = b.buffers(&out, &original, &original);

    let rect = do_types::geometry::CropRect {
        x: 100,
        y: 80,
        width: 256,
        height: 192,
    };
    let req = request(
        &[MetricId::Ssimulacra2, MetricId::Psnr],
        AnalysisExtent::Crop { rect },
        CompositeBackground::Black,
    );
    let cropped = measure_here(&b, &req, &inputs).unwrap();

    assert_eq!(cropped.scope, "crop 100,80 256×192 of 1024×768");
    for s in &cropped.scores {
        assert_eq!(s.extent, AnalysisExtent::Crop { rect });
        assert!(
            s.convention.contains("crop 100,80 256×192"),
            "{}",
            s.convention
        );
    }
    assert!(
        cropped
            .notes
            .iter()
            .any(|n| n.contains("not the whole image")),
        "{:?}",
        cropped.notes
    );

    let full = request(
        &[MetricId::Psnr],
        AnalysisExtent::FullImage,
        CompositeBackground::Black,
    );
    let whole = measure_here(&b, &full, &inputs).unwrap();
    assert_eq!(whole.scope, "full image (1024×768)");
    assert!(
        (value(&whole, MetricId::Psnr) - value(&cropped, MetricId::Psnr)).abs() > 1e-6,
        "a crop of a photograph should not score identically to the whole image"
    );
}

/// A region is scored over its bounding box, and the result says the mask shape was
/// ignored rather than pretending a feathered mask was honoured.
#[test]
fn a_region_is_scored_over_its_bounding_box_and_says_so() {
    let original = load_fixture("photo_synthetic_1024x768.png");
    let out = jpeg_roundtrip(&original, 40);
    let b = Bench::new();
    let mut inputs = b.buffers(&out, &original, &original);
    inputs.region_rect = Some(do_types::geometry::CropRect {
        x: 10,
        y: 10,
        width: 64,
        height: 48,
    });
    let req = request(
        &[MetricId::Psnr],
        AnalysisExtent::Region {
            region_id: "face".into(),
        },
        CompositeBackground::Black,
    );
    let r = measure_here(&b, &req, &inputs).unwrap();
    assert_eq!(r.scope, "region 'face' 10,10 64×48 of 1024×768");
    assert!(
        r.notes.iter().any(|n| n.contains("feathering")),
        "{:?}",
        r.notes
    );
}

/// An unresolved region id is a protocol failure naming the missing field, not a guess at
/// which pixels the region covers.
#[test]
fn a_region_with_no_rectangle_is_refused() {
    let img = load_fixture("gradient_gray8_256x32.png");
    let b = Bench::new();
    let inputs = b.buffers(&img, &img, &img);
    let req = request(
        &[MetricId::Psnr],
        AnalysisExtent::Region {
            region_id: "unresolved".into(),
        },
        CompositeBackground::Black,
    );
    let e = measure_here(&b, &req, &inputs).unwrap_err();
    assert_eq!(e.code, ErrorCode::ProtocolError);
    assert!(e.detail.unwrap().contains("region_rect"));
}

/// A sampled survey is aggregated honestly: SSIMULACRA2 as a mean that says it is a mean,
/// PSNR pooled exactly, and no difference map at all.
#[test]
fn a_sampled_survey_is_aggregated_with_its_limits_stated() {
    let original = load_fixture("photo_synthetic_1024x768.png");
    let out = jpeg_roundtrip(&original, 40);
    let b = Bench::new();
    let inputs = b.buffers(&out, &original, &original);
    let mut req = request(
        &[MetricId::Ssimulacra2, MetricId::Butteraugli, MetricId::Psnr],
        AnalysisExtent::Sampled { tiles: 4 },
        CompositeBackground::Black,
    );
    req.difference_maps = vec![DifferenceMapKind::AbsRgb];
    let r = measure_here(&b, &req, &inputs).unwrap();

    assert!(r.scope.starts_with("sampled: "), "{}", r.scope);
    let ss = r
        .scores
        .iter()
        .find(|s| s.metric == MetricId::Ssimulacra2)
        .unwrap();
    assert!(
        ss.note
            .as_deref()
            .unwrap_or_default()
            .contains("survey figure"),
        "{:?}",
        ss.note
    );
    let ba = r
        .scores
        .iter()
        .find(|s| s.metric == MetricId::Butteraugli)
        .unwrap();
    assert_eq!(
        ba.secondary, None,
        "a norm over disjoint tiles must not be invented"
    );
    let ps = r
        .scores
        .iter()
        .find(|s| s.metric == MetricId::Psnr)
        .unwrap();
    assert!(
        ps.note.as_deref().unwrap_or_default().contains("exact"),
        "{:?}",
        ps.note
    );
    assert!(
        r.maps.is_empty(),
        "a map of disjoint tiles must not be produced"
    );
    assert!(
        r.notes.iter().any(|n| n.contains("disjoint sampled tiles")),
        "{:?}",
        r.notes
    );
}

#[test]
fn sampled_tiles_stay_inside_the_image_and_are_capped() {
    for (w, h, want) in [
        (1024u32, 768u32, 4u32),
        (300, 300, 9),
        (64, 64, 4),
        (1024, 768, 999),
    ] {
        let rects = crate::sample_tiles(w, h, want);
        assert!(!rects.is_empty(), "{w}x{h} want {want}");
        assert!(rects.len() <= crate::MAX_SAMPLED_TILES as usize);
        for r in &rects {
            assert!(r.x + r.width <= w, "{r:?} escapes {w}x{h}");
            assert!(r.y + r.height <= h, "{r:?} escapes {w}x{h}");
            assert!(r.width > 0 && r.height > 0);
        }
    }
}

// ---------------------------------------------------------------------------------------
// Difference maps
// ---------------------------------------------------------------------------------------

/// The Butteraugli map is the tool's own output, with its legend taken from the raw PFM
/// distances — not a re-scaled invention, and never labelled as another metric.
#[test]
fn the_butteraugli_map_is_the_tools_own_with_a_legend_from_its_raw_distances() {
    let original = load_fixture("photo_synthetic_1024x768.png");
    let out = jpeg_roundtrip(&original, 40);
    let b = Bench::new();
    let inputs = b.buffers(&out, &original, &original);
    let mut req = request(&[], AnalysisExtent::FullImage, CompositeBackground::Black);
    req.difference_maps = vec![DifferenceMapKind::Butteraugli];
    let r = measure_here(&b, &req, &inputs).unwrap();

    let m = r
        .maps
        .iter()
        .find(|m| m.kind == DifferenceMapKind::Butteraugli)
        .expect("a Butteraugli map");
    assert_eq!(
        (m.display.width, m.display.height),
        (original.w, original.h)
    );
    assert!(
        m.legend_max > m.legend_min,
        "{} .. {}",
        m.legend_min,
        m.legend_max
    );
    assert!(m.legend_max > 0.0);
    assert_eq!(
        m.amplification, 1.0,
        "the tool's own map is never amplified"
    );
    assert!(m.units.contains("Butteraugli distance"), "{}", m.units);
    assert!(
        m.colouring.contains("butteraugli_main"),
        "the colouring must name its source: {}",
        m.colouring
    );
    // No absolute-difference view is ever labelled SSIMULACRA2 or Butteraugli.
    assert!(!m.colouring.contains("SSIMULACRA2"));
}

/// Amplification is applied, reported, and reflected in the legend, so an exaggerated view
/// can never be read as a measurement.
#[test]
fn absolute_difference_views_report_their_amplification_in_the_legend() {
    let original = load_fixture("photo_synthetic_1024x768.png");
    let out = jpeg_roundtrip(&original, 90);
    let b = Bench::new();
    let inputs = b.buffers(&out, &original, &original);

    let build = |amp: Option<f64>| {
        let mut req = request(&[], AnalysisExtent::FullImage, CompositeBackground::Black);
        req.difference_maps = vec![
            DifferenceMapKind::AbsRgb,
            DifferenceMapKind::AbsLuma,
            DifferenceMapKind::AbsChroma,
        ];
        req.map_amplification = amp;
        measure_here(&b, &req, &inputs).unwrap()
    };

    let raw = build(None);
    assert_eq!(raw.maps.len(), 3);
    for m in &raw.maps {
        assert_eq!(m.amplification, 1.0);
        assert_eq!(m.legend_min, 0.0);
        assert!((m.legend_max - 1.0).abs() < 1e-12, "{}", m.legend_max);
        assert!(m.units.contains("fraction of full scale"), "{}", m.units);
        assert!(m.colouring.contains("Grayscale ramp"), "{}", m.colouring);
    }

    let amplified = build(Some(20.0));
    for m in &amplified.maps {
        assert_eq!(m.amplification, 20.0);
        assert!((m.legend_max - 0.05).abs() < 1e-12, "{}", m.legend_max);
        assert!(m.colouring.contains("multiplied by 20"), "{}", m.colouring);
    }

    // An amplified view of the same pair must be visibly brighter than the raw one.
    let brightness = |r: &MetricsResult| -> u64 {
        let m = r
            .maps
            .iter()
            .find(|m| m.kind == DifferenceMapKind::AbsRgb)
            .unwrap();
        let p = b.scratch().join(&m.display.handle);
        std::fs::read(p)
            .unwrap()
            .chunks_exact(4)
            .map(|px| u64::from(px[0]))
            .sum()
    };
    assert!(brightness(&amplified) > brightness(&raw));

    // A nonsense amplification falls back to raw and says so rather than producing NaNs.
    let broken = build(Some(f64::NAN));
    assert_eq!(broken.maps[0].amplification, 1.0);
    assert!(
        broken
            .notes
            .iter()
            .any(|n| n.contains("not a positive finite number")),
        "{:?}",
        broken.notes
    );
}

/// Difference-map handles are scratch-relative paths with forward slashes — the artifact
/// handle convention the worker and the app already share.
#[test]
fn map_handles_are_scratch_relative_forward_slash_paths() {
    let img = load_fixture("gradient_gray8_256x32.png");
    let out = jpeg_roundtrip(&img, 50);
    let b = Bench::new();
    let inputs = b.buffers(&out, &img, &img);
    let mut req = request(&[], AnalysisExtent::FullImage, CompositeBackground::Black);
    req.difference_maps = vec![DifferenceMapKind::AbsLuma];
    let r = measure_here(&b, &req, &inputs).unwrap();
    let h = &r.maps[0].display.handle;
    assert!(h.starts_with("metrics/"), "{h}");
    assert!(!h.contains('\\'), "{h}");
    assert!(!Path::new(h).is_absolute(), "{h}");
    let expected_len = (r.maps[0].display.width * r.maps[0].display.height * 4) as usize;
    let bytes = std::fs::read(b.scratch().join(h)).unwrap();
    assert_eq!(bytes.len(), expected_len);
    assert_eq!(r.maps[0].display.stride, r.maps[0].display.width * 4);
}

// ---------------------------------------------------------------------------------------
// Basis
// ---------------------------------------------------------------------------------------

/// The two bases compare different things and must be labelled differently. Here the
/// "processed reference" has been sharpened relative to the original, so the
/// compression-only score is much better than the total-change score.
#[test]
fn the_two_bases_measure_different_references_and_label_which() {
    let original = load_fixture("photo_synthetic_1024x768.png");
    // A processed reference that differs from the original: every sample darkened.
    let mut processed = original.clone();
    for p in processed.px.chunks_exact_mut(4) {
        for c in p[..3].iter_mut() {
            *c = c.saturating_sub(40);
        }
    }
    let out = jpeg_roundtrip(&processed, 95);

    let b = Bench::new();
    let inputs = MetricsBuffers {
        output_display: b.put("output", &out),
        reference_display: b.put("reference", &processed),
        original_display: b.put("original", &original),
        sdr_path: SdrPathStatus::Sdr,
        region_rect: None,
    };

    let on = |basis: ComparisonBasis| {
        let mut req = request(
            &[MetricId::Psnr],
            AnalysisExtent::FullImage,
            CompositeBackground::Black,
        );
        req.basis = basis;
        measure_here(&b, &req, &inputs).unwrap()
    };
    let compression = on(ComparisonBasis::CompressionOnly);
    let total = on(ComparisonBasis::TotalProcessingChange);

    assert!(
        value(&compression, MetricId::Psnr) > value(&total, MetricId::Psnr) + 10.0,
        "compression-only {} should be far better than total change {}",
        value(&compression, MetricId::Psnr),
        value(&total, MetricId::Psnr)
    );
    assert_eq!(compression.basis, ComparisonBasis::CompressionOnly);
    assert!(compression.scores[0]
        .convention
        .contains("compression only"));
    assert!(total.scores[0]
        .convention
        .contains("total processing change"));
}

// ---------------------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------------------

/// An HDR source with no SDR mapping is refused. Both reference tools are SDR metrics and
/// a number produced from PQ-referred samples would be meaningless.
#[test]
fn unmapped_hdr_is_refused_rather_than_scored() {
    let img = load_fixture("gradient_rgb16_1024x64.png");
    let b = Bench::new();
    let mut inputs = b.buffers(&img, &img, &img);
    inputs.sdr_path = SdrPathStatus::HdrUnmapped {
        reason: "PQ transfer function with no tone-mapping policy selected".into(),
    };
    let req = request(
        &all_three(),
        AnalysisExtent::FullImage,
        CompositeBackground::Black,
    );
    let e = measure_here(&b, &req, &inputs).unwrap_err();
    assert_eq!(e.code, ErrorCode::UnsupportedVariant);
    assert!(e.detail.unwrap().contains("PQ transfer function"));
    assert!(e.suggestion.is_some());
}

/// A mapped HDR source *is* scored — the SDR rendering is what the user sees — but the
/// result says so in its notes.
#[test]
fn mapped_hdr_is_scored_and_labelled_as_the_sdr_rendering() {
    let img = load_fixture("gradient_rgb16_1024x64.png");
    let out = jpeg_roundtrip(&img, 80);
    let b = Bench::new();
    let mut inputs = b.buffers(&out, &img, &img);
    inputs.sdr_path = SdrPathStatus::HdrMappedToSdr {
        policy: "reinhard-100nit".into(),
    };
    let req = request(
        &[MetricId::Ssimulacra2],
        AnalysisExtent::FullImage,
        CompositeBackground::Black,
    );
    let r = measure_here(&b, &req, &inputs).unwrap();
    assert!(r.scores[0].value < crate::tools::SSIMULACRA2_MAX);
    assert!(
        r.notes
            .iter()
            .any(|n| n.contains("reinhard-100nit") && n.contains("SDR rendering")),
        "{:?}",
        r.notes
    );
}

/// A request with no buffers is unserviceable and names the missing field.
#[test]
fn a_request_without_buffers_is_a_protocol_error() {
    let b = Bench::new();
    let req = request(
        &all_three(),
        AnalysisExtent::FullImage,
        CompositeBackground::Black,
    );
    let e = measure(&native_bin(), b.scratch(), &req).unwrap_err();
    assert_eq!(e.code, ErrorCode::ProtocolError);
    assert!(e
        .detail
        .unwrap()
        .contains("MetricsRequest::buffers is None"));
}

#[test]
fn a_request_asking_for_nothing_is_refused() {
    let img = load_fixture("gradient_gray8_256x32.png");
    let b = Bench::new();
    let inputs = b.buffers(&img, &img, &img);
    let req = request(&[], AnalysisExtent::FullImage, CompositeBackground::Black);
    let e = measure_here(&b, &req, &inputs).unwrap_err();
    assert_eq!(e.code, ErrorCode::IncompatibleParameters);
}

/// Mismatched geometry means the caller paired the wrong buffers; guessing a resample here
/// would change the score by an unknown amount.
#[test]
fn mismatched_buffer_geometry_is_refused() {
    let big = load_fixture("photo_synthetic_1024x768.png");
    let small = load_fixture("noise_rgb_512.png");
    let b = Bench::new();
    let inputs = MetricsBuffers {
        output_display: b.put("output", &small),
        reference_display: b.put("reference", &big),
        original_display: b.put("original", &big),
        sdr_path: SdrPathStatus::Sdr,
        region_rect: None,
    };
    let req = request(
        &[MetricId::Psnr],
        AnalysisExtent::FullImage,
        CompositeBackground::Black,
    );
    let e = measure_here(&b, &req, &inputs).unwrap_err();
    assert_eq!(e.code, ErrorCode::IncompatibleParameters);
    assert!(e.detail.unwrap().contains("512"));
}

/// A tool that cannot read its input fails as `HelperFailed` and carries the tool's own
/// message. The metric tools print that message on stdout, so the excerpt must include
/// both streams.
#[test]
fn a_tool_that_rejects_its_input_reports_helper_failed_with_the_tools_message() {
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("good.png");
    let bad = dir.path().join("bad.png");
    crate::pngio::write_rgb(
        &good,
        &crate::image::Rgb {
            width: 8,
            height: 8,
            depth: 8,
            px: vec![128; 8 * 8 * 3],
        },
    )
    .unwrap();
    std::fs::write(&bad, b"this is not a PNG at all").unwrap();

    let e = crate::tools::ssimulacra2(
        &native_bin(),
        &good,
        &bad,
        Duration::from_secs(30),
        &never(),
    )
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::HelperFailed);
    let detail = e.detail.unwrap();
    assert!(
        detail.contains("Could not decode") || detail.contains("decode"),
        "the tool's own message must survive: {detail}"
    );
    assert!(detail.contains("command:"), "{detail}");
}

/// Two images of different sizes reach the tool only through a caller bug, and the tool's
/// own refusal is reported rather than a fabricated score.
#[test]
fn a_size_mismatch_at_the_tool_is_reported_not_scored() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.png");
    let bb = dir.path().join("b.png");
    let mk = |p: &Path, n: u32| {
        crate::pngio::write_rgb(
            p,
            &crate::image::Rgb {
                width: n,
                height: n,
                depth: 8,
                px: vec![64; (n * n * 3) as usize],
            },
        )
        .unwrap()
    };
    mk(&a, 16);
    mk(&bb, 32);
    let e = crate::tools::ssimulacra2(&native_bin(), &a, &bb, Duration::from_secs(30), &never())
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::HelperFailed);
    assert!(e.detail.unwrap().to_lowercase().contains("mismatch"));
}

/// Cancellation kills the tool: the whole measurement returns `Canceled` and does not wait
/// for the helper to finish on its own.
#[test]
fn cancellation_stops_a_measurement() {
    let img = load_fixture("photo_synthetic_1024x768.png");
    let b = Bench::new();
    let inputs = b.buffers(&jpeg_roundtrip(&img, 50), &img, &img);
    let req = request(
        &all_three(),
        AnalysisExtent::FullImage,
        CompositeBackground::Black,
    );
    let e = measure_with(&native_bin(), b.scratch(), &req, &inputs, &|| true).unwrap_err();
    assert_eq!(e.code, ErrorCode::Canceled);
}

/// A build without the reference tools reports a capability gate, not a crash and not a
/// substitute score.
#[test]
fn a_bundle_without_the_tools_reports_a_gate() {
    let img = load_fixture("gradient_gray8_256x32.png");
    let b = Bench::new();
    let inputs = b.buffers(&img, &img, &img);
    let empty = tempfile::tempdir().unwrap();
    let req = request(
        &[MetricId::Ssimulacra2],
        AnalysisExtent::FullImage,
        CompositeBackground::Black,
    );
    let e = measure_with(empty.path(), b.scratch(), &req, &inputs, &never()).unwrap_err();
    assert_eq!(e.code, ErrorCode::UnsupportedByEngine);

    // PSNR is built in, so it still works with no bundle at all.
    let req = request(
        &[MetricId::Psnr],
        AnalysisExtent::FullImage,
        CompositeBackground::Black,
    );
    let r = measure_with(empty.path(), b.scratch(), &req, &inputs, &never()).unwrap();
    assert_eq!(r.scores[0].value, crate::psnr::Psnr::CAP_DB);
}

/// A handle that tries to escape the scratch directory is rejected before any file is
/// opened.
#[test]
fn a_traversing_buffer_handle_is_rejected() {
    let img = load_fixture("gradient_gray8_256x32.png");
    let b = Bench::new();
    let mut inputs = b.buffers(&img, &img, &img);
    inputs.output_display.handle = "../../secrets.rgba".into();
    let req = request(
        &[MetricId::Psnr],
        AnalysisExtent::FullImage,
        CompositeBackground::Black,
    );
    let e = measure_here(&b, &req, &inputs).unwrap_err();
    assert_eq!(e.code, ErrorCode::Unauthorized);
}

/// A metric named twice costs one run, not two.
#[test]
fn a_repeated_metric_is_measured_once() {
    let img = load_fixture("gradient_gray8_256x32.png");
    let b = Bench::new();
    let inputs = b.buffers(&img, &img, &img);
    let mut req = request(&[], AnalysisExtent::FullImage, CompositeBackground::Black);
    req.metrics = vec![MetricId::Psnr, MetricId::Psnr, MetricId::Psnr];
    let r = measure_here(&b, &req, &inputs).unwrap();
    assert_eq!(r.scores.len(), 1);
}
