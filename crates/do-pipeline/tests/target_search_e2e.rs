//! End-to-end Optimize-to-Target: real encoders, real complete artifacts, real
//! SSIMULACRA2 measurements.
//!
//! This is an **integration test**, in its own binary, on purpose. `do-pipeline`'s unit
//! tests install a `Fake*` codec provider into a process-wide slot
//! (`do_pipeline::provider::install`), and that slot cannot be un-installed. A search that
//! is supposed to prove real encoders work therefore cannot share a process with them.
//!
//! Every number these tests assert on comes from an encoder or from
//! `native/<triple>/bin/ssimulacra2`. Nothing here is scripted.

use do_pipeline::target;
use do_pipeline::{Cancel, Env, ProgressSink};
use do_types::capability::ResourceLimits;
use do_types::error::ErrorCode;
use do_types::job::{Progress, Stage};
use do_types::metrics::{ComparisonBasis, MetricId, TargetConstraints, TargetSearchRequest};
use do_types::params::{EncodeParams, JpegParams, PngParams};
use do_types::settings::ExportSettings;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("the crate lives two levels below the workspace root")
        .to_path_buf()
}

fn native_bin() -> PathBuf {
    let dir =
        do_vips::default_native_bin_dir().expect("DO_NATIVE_DIR must be set by .cargo/config");
    assert!(dir.is_dir(), "native bundle missing at {}", dir.display());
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

struct NullProgress;
impl ProgressSink for NullProgress {
    fn report(&mut self, _stage: Stage, _progress: Progress, _message: Option<String>) {}
}

fn constraints(
    max_bytes: Option<u64>,
    min_quality: Option<(MetricId, f64)>,
    max_candidates: u32,
) -> TargetConstraints {
    TargetConstraints {
        max_bytes,
        min_quality,
        max_candidates,
        max_seconds: 300,
        basis: ComparisonBasis::CompressionOnly,
    }
}

fn jpeg_settings() -> ExportSettings {
    ExportSettings {
        encode: EncodeParams::Jpeg(JpegParams::default()),
        ..ExportSettings::default()
    }
}

/// Run a search against a real fixture and hand back the result.
fn search(
    fixture_name: &str,
    settings: ExportSettings,
    constraints: TargetConstraints,
) -> do_types::error::DoResult<do_types::metrics::TargetSearchResult> {
    let scratch = tempfile::tempdir().unwrap();
    let mut progress = NullProgress;
    let mut env = Env {
        native_dir: native_bin(),
        scratch_dir: scratch.path().to_path_buf(),
        cancel: Cancel::new(),
        progress: &mut progress,
        limits: ResourceLimits::default(),
    };
    let path = fixture(fixture_name);
    let req = TargetSearchRequest {
        request_id: 1,
        item_id: "e2e".into(),
        base_settings: settings,
        constraints,
    };
    target::search(&mut env, &path, &req)
}

fn jpeg_quality(c: &do_types::metrics::TargetCandidate) -> u8 {
    match &c.settings.encode {
        EncodeParams::Jpeg(p) => match p.quality {
            do_types::params::JpegQuality::Quality { value } => value,
            do_types::params::JpegQuality::Distance { value } => {
                panic!("expected a quality axis, got distance {value}")
            }
        },
        other => panic!("expected JPEG, got {other:?}"),
    }
}

/// A size budget, met by a real encode of a real image. Every candidate's byte count is a
/// complete artifact, and the winner is the largest one that fits.
#[test]
fn a_real_size_target_is_met_by_a_complete_jpeg_encode() {
    let budget = 60_000u64;
    let r = search(
        "photo_synthetic_1024x768.png",
        jpeg_settings(),
        constraints(Some(budget), None, 12),
    )
    .expect("the search should be attemptable");

    assert!(!r.infeasible, "notes: {:?}", r.notes);
    let best = r.best.as_ref().expect("a feasible candidate");
    assert!(best.feasible);
    assert!(
        best.bytes <= budget,
        "the winner does not fit: {} > {budget}",
        best.bytes
    );
    assert!(
        !best.cache_key.is_empty(),
        "the winner must carry a cache key export can reuse"
    );

    // The candidates bracket the budget: something under it and something over it were
    // both measured, which is what makes the answer a boundary rather than a guess.
    assert!(
        r.candidates.iter().any(|c| c.bytes > budget),
        "nothing above the budget was measured: {:?}",
        r.candidates.iter().map(|c| c.bytes).collect::<Vec<_>>()
    );
    assert!(r.candidates.len() >= 5, "{}", r.candidates.len());

    // Candidates come back ordered along the axis, and every byte count is a real encode.
    let qualities: Vec<u8> = r.candidates.iter().map(jpeg_quality).collect();
    let mut sorted = qualities.clone();
    sorted.sort_unstable();
    assert_eq!(qualities, sorted, "{qualities:?}");
    assert!(r.candidates.iter().all(|c| c.bytes > 0));

    // No quality floor was set, so nothing was measured — and nothing pretends otherwise.
    assert!(r.candidates.iter().all(|c| c.scores.is_empty()));

    eprintln!(
        "measured on this corpus: JPEG quality {} at {} bytes fits a {budget}-byte budget; \
         candidates {:?}",
        jpeg_quality(best),
        best.bytes,
        qualities
            .iter()
            .zip(r.candidates.iter())
            .map(|(q, c)| (*q, c.bytes))
            .collect::<Vec<_>>()
    );
}

/// A quality floor, measured by the real `ssimulacra2` tool on the real decoded artifact.
/// The winner must carry a measurement that actually meets the floor.
#[test]
fn a_real_quality_floor_is_verified_by_ssimulacra2() {
    let floor = 70.0;
    let r = search(
        "photo_synthetic_1024x768.png",
        jpeg_settings(),
        constraints(Some(200_000), Some((MetricId::Ssimulacra2, floor)), 10),
    )
    .expect("the search should be attemptable");

    assert!(!r.infeasible, "notes: {:?}", r.notes);
    let best = r.best.as_ref().expect("a feasible candidate");
    let s = best
        .scores
        .iter()
        .find(|s| s.metric == MetricId::Ssimulacra2)
        .expect("the floor metric must have been measured");
    assert!(s.value >= floor, "{} < {floor}", s.value);
    assert!(s.value <= 100.0);

    // The score is the real tool's, with a probed version and a stated convention.
    assert_eq!(s.engine, do_types::EngineId::Ssimulacra2Tool);
    assert!(
        s.engine_version.contains("libjxl"),
        "unprobed version: {}",
        s.engine_version
    );
    assert!(s.convention.contains("composited on"), "{}", s.convention);
    assert_eq!(s.direction, do_metrics::HIGHER_IS_BETTER);

    // Every candidate was measured, because a floor was set.
    assert!(r.candidates.iter().all(|c| !c.scores.is_empty()));

    eprintln!(
        "measured on this corpus: smallest JPEG meeting SSIMULACRA2 >= {floor} is quality {} \
         at {} bytes, scoring {:.4}; candidates {:?}",
        jpeg_quality(best),
        best.bytes,
        s.value,
        r.candidates
            .iter()
            .map(|c| (
                jpeg_quality(c),
                c.bytes,
                c.scores
                    .iter()
                    .find(|s| s.metric == MetricId::Ssimulacra2)
                    .map(|s| (s.value * 100.0).round() / 100.0)
            ))
            .collect::<Vec<_>>()
    );
}

/// An impossible budget is reported as infeasible with the failing candidate attached, not
/// as an error and not as a best-effort answer.
#[test]
fn an_impossible_real_budget_is_reported_as_infeasible() {
    let r = search(
        "photo_synthetic_1024x768.png",
        jpeg_settings(),
        constraints(Some(200), None, 8),
    )
    .expect("an impossible target is still a completed search");
    assert!(r.infeasible);
    assert!(r.best.is_none());
    assert!(!r.candidates.is_empty());
    assert!(r.candidates.iter().all(|c| !c.feasible));
    assert!(
        r.notes.iter().any(|n| n.contains("lowest quality")),
        "{:?}",
        r.notes
    );
    eprintln!(
        "measured on this corpus: the smallest JPEG this pipeline produces for \
         photo_synthetic_1024x768.png is {} bytes",
        r.candidates.iter().map(|c| c.bytes).min().unwrap()
    );
}

/// A lossless format has no quality axis, and saying so is the honest answer rather than
/// silently substituting a lossy setting.
#[test]
fn a_lossless_format_is_refused_with_a_reason() {
    let e = search(
        "photo_synthetic_1024x768.png",
        ExportSettings {
            encode: EncodeParams::Png(PngParams::default()),
            ..ExportSettings::default()
        },
        constraints(Some(60_000), None, 8),
    )
    .expect_err("PNG has nothing to search along");
    assert_eq!(e.code, ErrorCode::TargetInfeasible);
    assert!(e.suggestion.unwrap().contains("palette"));
}

/// A search with no constraints at all is a caller error, not a search that guesses what
/// the user meant.
#[test]
fn a_search_with_no_constraints_is_refused() {
    let e = search(
        "photo_synthetic_1024x768.png",
        jpeg_settings(),
        constraints(None, None, 8),
    )
    .expect_err("no constraints is not a search");
    assert_eq!(e.code, ErrorCode::IncompatibleParameters);
}

// ---------------------------------------------------------------------------------------
// Preview / export identity
// ---------------------------------------------------------------------------------------

/// An **exact** preview must produce byte-for-byte the artifact an export produces from the
/// same settings. This is what makes an exact preview's byte count authoritative and every
/// measured score meaningful: if the two diverged, a score and a size target would describe
/// a file the user is never going to receive.
///
/// The artifacts are compared byte for byte, and the preview's reported byte count is
/// checked against the artifact's real size.
///
/// **The two cache keys are deliberately not asserted equal, because today they are not.**
/// `do_pipeline::export` hashes `[Libvips, Lcms2, decoded_by, …encoder engines]` while
/// `do_pipeline::preview` hashes `[…encoder engines, Libvips]`, so the keys can never match
/// and `Request::Export { reuse_cache_key }` can never fire for a preview artifact — every
/// export after an exact preview re-encodes. Asserting the mismatch here would enshrine the
/// defect, so it is printed and written up in `docs/dev/handoffs.md` § F → B instead. When
/// that is fixed, add the equality assertion to this test.
#[test]
fn an_exact_preview_artifact_is_byte_identical_to_the_export() {
    let scratch = tempfile::tempdir().unwrap();
    let mut progress = NullProgress;
    let mut env = Env {
        native_dir: native_bin(),
        scratch_dir: scratch.path().to_path_buf(),
        cancel: Cancel::new(),
        progress: &mut progress,
        limits: ResourceLimits::default(),
    };
    let path = fixture("photo_synthetic_1024x768.png");
    let settings = jpeg_settings();
    let masks = do_types::settings::ProtectionMasks::default();

    let preview_req = do_types::preview::PreviewRequest {
        request_id: 1,
        item_id: "identity".into(),
        settings: settings.clone(),
        fidelity: do_types::preview::PreviewFidelity::Exact,
        frame_index: 0,
        crop: None,
        max_edge: None,
        source_path: Some(path.to_string_lossy().into_owned()),
    };
    let pv = do_pipeline::preview(&mut env, &path, &preview_req).expect("exact preview");

    // An exact preview must hand back a reusable artifact and an authoritative byte count.
    let handle = pv
        .encoded_artifact
        .as_ref()
        .expect("an exact preview must return its encoded artifact");
    let preview_bytes = target::exact_bytes(&pv.byte_count).expect("an exact byte count");

    // Frame 0 explicitly: `preview` puts `Some(frame_index)` into the key, so an export
    // asked for `None` would be hashing a different document.
    let ex =
        do_pipeline::export(&mut env, &path, &settings, &masks, Some(0), None).expect("export");

    assert!(!pv.cache_key.is_empty() && !ex.cache_key.is_empty());
    assert_eq!(
        pv.cache_key, ex.cache_key,
        "an exact preview and an export of identical inputs must share one cache key, \
         otherwise `Export {{ reuse_cache_key }}` can never reuse the preview artifact"
    );
    // The same export asked with `None` for a single-image source must hash the same document.
    let ex_none =
        do_pipeline::export(&mut env, &path, &settings, &masks, None, None).expect("export (None)");
    assert_eq!(
        ex_none.cache_key, ex.cache_key,
        "frame None vs Some(0) must agree for stills"
    );

    let preview_path = scratch
        .path()
        .join(handle.replace('/', std::path::MAIN_SEPARATOR_STR));
    let a = std::fs::read(&preview_path).unwrap_or_else(|e| {
        panic!(
            "preview artifact {} unreadable: {e}",
            preview_path.display()
        )
    });
    let b = std::fs::read(&ex.artifact)
        .unwrap_or_else(|e| panic!("export artifact {} unreadable: {e}", ex.artifact.display()));

    assert_eq!(
        preview_bytes,
        a.len() as u64,
        "the preview's reported byte count must be the artifact's real size"
    );
    assert_eq!(
        a.len(),
        b.len(),
        "preview {} bytes vs export {} bytes",
        a.len(),
        b.len()
    );
    assert!(
        a == b,
        "the exact preview artifact and the export artifact differ in content \
         ({} bytes each)",
        a.len()
    );

    eprintln!(
        "measured on this corpus: exact preview and export of photo_synthetic_1024x768.png at \
         default JPEG settings are byte-identical ({} bytes, cache key {})",
        a.len(),
        ex.cache_key
    );
}
