//! `metrics_request` and `target_search_start` through the **real** worker, the real
//! metric tools and the application's own host code.
//!
//! Workstream C's own gap note said it plainly: "`metrics_request` and
//! `target_search_start` were not run through the app. They are wired to
//! `do_metrics::measure` and `crate::target::search`, both of which have their own tests,
//! but no score has been produced through the IPC surface in this session."
//! (`docs/dev/handoffs.md` § C "Known gaps" 5.) This file closes that.
//!
//! What is real here and what is not:
//!
//! * **Real**: the `do-worker` child process, the bundled libvips and MozJPEG, the pinned
//!   `ssimulacra2.exe` and `butteraugli_main.exe`, the fixture corpus, `do_scheduler`'s
//!   worker pool, the app's [`detail_oriented_lib::target`] request builders and its
//!   [`detail_oriented_lib::target::PoolMeasure`] search host — the same host
//!   `target_search_start` constructs.
//! * **Not real**: the Tauri `AppHandle`. `AppState` cannot be built without a window, so
//!   the two Tauri commands' event emission and cancellation-map bookkeeping are not
//!   exercised; everything below the command function is. The commands' own request-id
//!   handling is covered by the unit tests in `commands/interactive.rs`.
//!
//! # Requirements, and what happens without them
//!
//! A built `do-worker`, the native bundle and the generated corpus. Any of them missing
//! prints a `SKIPPED:` line naming what is absent and returns — a test that quietly passed
//! without starting a worker would be worse than no test at all.

use detail_oriented_lib::commands::interactive::PreviewHost;
use detail_oriented_lib::target;
use do_protocol::{Request, Response};
use do_types::metrics::{
    AnalysisExtent, ComparisonBasis, CompositeBackground, DifferenceMapKind, MetricId,
    MetricsBuffers, MetricsRequest, SdrPathStatus, TargetConstraints, TargetSearchRequest,
};
use do_types::preview::{ByteCount, PreviewFidelity, PreviewRequest, PreviewResult};
use do_types::settings::ExportSettings;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri has a parent")
        .to_path_buf()
}

/// Directories a `do-worker` could have been built into, **this run's own target directory
/// first**.
///
/// An integration pass runs with `CARGO_TARGET_DIR=target/integ` so it does not fight
/// another build for file locks, and the staged sidecar in `src-tauri/binaries` is then
/// whatever the last `scripts/stage-sidecar.ps1` put there — possibly a worker built before
/// the change under test. Testing an old worker against new assertions is worse than not
/// testing at all.
fn worker_candidates() -> Vec<PathBuf> {
    let repo = repo_root();
    let mut v = Vec::new();
    // `…/<target dir>/debug/deps/<this test>.exe` → `…/<target dir>/debug`.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(profile_dir) = exe.parent().and_then(Path::parent) {
            v.push(profile_dir.to_path_buf());
        }
    }
    v.push(repo.join("src-tauri").join("binaries"));
    v.push(repo.join("target").join("debug"));
    v.push(repo.join("target").join("release"));
    v
}

fn worker_exe() -> Option<PathBuf> {
    let candidates = worker_candidates();
    if let Some(found) = do_scheduler::find_worker_exe(&candidates, option_env!("TARGET")) {
        return Some(found);
    }
    let ext = std::env::consts::EXE_SUFFIX;
    candidates
        .into_iter()
        .map(|d| d.join(format!("do-worker{ext}")))
        .find(|p| p.is_file())
}

struct Env {
    scheduler: Arc<do_scheduler::Scheduler>,
    fixtures: PathBuf,
    scratch: PathBuf,
}

/// Start a scheduler wired to the real worker, or explain what is missing.
fn env(name: &str) -> Option<Env> {
    let Some(worker) = worker_exe() else {
        eprintln!("SKIPPED: no do-worker binary; run `cargo build -p do-worker`");
        return None;
    };
    // Both bundle layouts, resolved by the app's own code rather than a second guess.
    let Some(native_bin) = detail_oriented_lib::paths::native_bin_dir(&repo_root().join("native"))
    else {
        eprintln!("SKIPPED: no native bundle under native/; run scripts/fetch-native.ps1");
        return None;
    };
    let fixtures = repo_root().join("fixtures").join("generated");
    if !fixtures.is_dir() {
        eprintln!("SKIPPED: no fixture corpus at {}", fixtures.display());
        return None;
    }

    let scratch = repo_root().join("target").join("integ-out").join(name);
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("create the scratch directory");

    let mut cfg = do_scheduler::SchedulerConfig::new(worker, scratch.clone(), native_bin.clone());
    cfg.journal_path = Some(scratch.join("journal.sqlite"));
    cfg.app_version = format!("{}-integ", env!("CARGO_PKG_VERSION"));
    cfg.limits = do_types::capability::ResourceLimits {
        // A search runs a dozen full encodes plus a dozen SSIMULACRA2 passes; the default
        // deadline would look like an engine failure.
        max_worker_seconds: 600,
        ..Default::default()
    };
    // The bundle first on PATH, exactly as `AppPaths::worker_env` does, so the modules
    // libvips dlopens resolve to the bundled copies of their dependencies.
    let mut worker_env = vec![(
        detail_oriented_lib::paths::NATIVE_DIR_ENV.to_string(),
        repo_root().join("native").display().to_string(),
    )];
    if cfg!(windows) {
        let existing = std::env::var("PATH").unwrap_or_default();
        worker_env.push((
            "PATH".to_string(),
            format!("{};{existing}", native_bin.display()),
        ));
    }
    cfg.worker_env = worker_env;

    let plan = do_scheduler::ConcurrencyPlan {
        workers: 2,
        codec_threads_per_worker: 3,
        worker_memory_budget: 2 * 1024 * 1024 * 1024,
        total_memory_budget: 8 * 1024 * 1024 * 1024,
    };
    let scheduler = Arc::new(
        do_scheduler::Scheduler::start_with_plan(
            cfg,
            Arc::new(do_scheduler::batch::NullEvents),
            plan,
        )
        .expect("start the scheduler"),
    );
    Some(Env {
        scheduler,
        fixtures,
        scratch,
    })
}

fn settings_for(format: do_types::Format) -> ExportSettings {
    ExportSettings {
        encode: do_types::params::EncodeParams::default_for(format)
            .unwrap_or_else(|| panic!("{format:?} is a writable destination")),
        ..ExportSettings::default()
    }
}

/// One exact preview through the pool: a complete encode, its metadata muxed, decoded
/// again, with all three comparison buffers.
fn exact_preview(e: &Env, source: &Path, settings: &ExportSettings) -> PreviewResult {
    let request_id = e.scheduler.next_request_id();
    let req = PreviewRequest {
        request_id,
        item_id: "integ".into(),
        settings: settings.clone(),
        fidelity: PreviewFidelity::Exact,
        frame_index: 0,
        crop: None,
        max_edge: None,
        source_path: Some(source.display().to_string()),
    };
    match e
        .scheduler
        .request_now(Request::Preview(req))
        .expect("the preview request reached a worker")
    {
        Response::Previewed { result, .. } => result,
        other => panic!("the worker answered a preview with {other:?}"),
    }
}

fn buffers_of(result: &PreviewResult) -> MetricsBuffers {
    MetricsBuffers {
        output_display: result.output_display.clone(),
        reference_display: result.reference_display.clone(),
        original_display: result.original_display.clone(),
        sdr_path: if result.sdr_rendering_of_hdr {
            SdrPathStatus::HdrMappedToSdr {
                policy: "the HDR policy in these export settings".into(),
            }
        } else {
            SdrPathStatus::Sdr
        },
        region_rect: None,
    }
}

#[test]
fn a_metrics_request_on_an_exact_preview_returns_real_scores_and_a_real_difference_map() {
    let Some(e) = env("metrics") else { return };
    let source = e.fixtures.join("photo_synthetic_1024x768.png");
    if !source.is_file() {
        eprintln!("SKIPPED: missing fixture {}", source.display());
        return;
    }

    // A JPEG at the application's own defaults, so the numbers are the ones a user gets.
    let settings = settings_for(do_types::Format::Jpeg);
    let preview = exact_preview(&e, &source, &settings);
    let ByteCount::Exact {
        bytes: encoded_bytes,
    } = preview.byte_count
    else {
        panic!(
            "an exact preview must report a complete encode, got {:?}",
            preview.byte_count
        );
    };
    assert!(encoded_bytes > 0);
    assert!(
        preview.encoded_artifact.is_some(),
        "an exact preview must publish its artifact so a score describes a real file"
    );

    let request_id = e.scheduler.next_request_id();
    let req = MetricsRequest {
        request_id,
        item_id: "integ".into(),
        cache_key: preview.cache_key.clone(),
        basis: ComparisonBasis::CompressionOnly,
        extent: AnalysisExtent::FullImage,
        metrics: vec![MetricId::Ssimulacra2, MetricId::Butteraugli, MetricId::Psnr],
        background: CompositeBackground::Black,
        difference_maps: vec![DifferenceMapKind::Butteraugli, DifferenceMapKind::AbsRgb],
        buffers: Some(buffers_of(&preview)),
        map_amplification: None,
    };
    let started = Instant::now();
    let (result, artifacts) = match e
        .scheduler
        .request_now(Request::Metrics(req))
        .expect("the metrics request reached a worker")
    {
        Response::Measured { result, artifacts } => (result, artifacts),
        other => panic!("the worker answered a metrics request with {other:?}"),
    };
    let wall_ms = started.elapsed().as_millis();

    // ---- the three scores are real numbers from the pinned tools -----------------------
    assert_eq!(result.scores.len(), 3, "{:#?}", result);
    for metric in [MetricId::Ssimulacra2, MetricId::Butteraugli, MetricId::Psnr] {
        let s = result
            .scores
            .iter()
            .find(|s| s.metric == metric)
            .unwrap_or_else(|| panic!("{metric:?} was not measured: {:#?}", result.scores));
        assert!(s.value.is_finite(), "{metric:?} is not finite: {s:?}");
        assert!(
            !s.engine_version.is_empty(),
            "{metric:?} carries no engine version: {s:?}"
        );
        assert!(!s.convention.is_empty(), "{metric:?} states no convention");
        assert!(
            s.direction == do_metrics::HIGHER_IS_BETTER
                || s.direction == do_metrics::LOWER_IS_BETTER,
            "{metric:?} has an unrecognised direction token {:?}",
            s.direction
        );
    }
    let ss = score(&result, MetricId::Ssimulacra2);
    let ba = score(&result, MetricId::Butteraugli);
    let psnr = score(&result, MetricId::Psnr);
    // A default-quality JPEG of a synthetic photograph is a good but not perfect encode.
    // These bounds are wide on purpose: they must fail on a fabricated or degenerate
    // number (0, 100, NaN) without pinning an encoder version's exact output.
    assert!(
        (10.0..100.0).contains(&ss),
        "SSIMULACRA2 out of the plausible range for a lossy encode: {ss}"
    );
    assert!(
        ba > 0.0 && ba < 25.0,
        "Butteraugli out of the plausible range for a lossy encode: {ba}"
    );
    assert!(
        (10.0..80.0).contains(&psnr),
        "PSNR out of the plausible range for a lossy encode: {psnr} dB"
    );

    // ---- the difference map is a real artifact on disk ---------------------------------
    assert_eq!(result.maps.len(), 2, "{:#?}", result.maps);
    let butteraugli_map = result
        .maps
        .iter()
        .find(|m| m.kind == DifferenceMapKind::Butteraugli)
        .expect("the Butteraugli difference map");
    assert!(!butteraugli_map.colouring.is_empty());
    assert!(butteraugli_map.legend_max >= butteraugli_map.legend_min);
    assert_eq!(
        (
            butteraugli_map.display.width,
            butteraugli_map.display.height
        ),
        (preview.output_display.width, preview.output_display.height),
        "the map is not at the geometry that was compared"
    );
    for m in &result.maps {
        let (_, artifact) = artifacts
            .iter()
            .find(|(handle, _)| *handle == m.display.handle)
            .unwrap_or_else(|| panic!("no artifact backs map handle {:?}", m.display.handle));
        let on_disk = e.scratch.join(&artifact.rel_path);
        assert!(
            on_disk.is_file(),
            "{:?} was reported but {} does not exist",
            m.kind,
            on_disk.display()
        );
        assert_eq!(
            std::fs::metadata(&on_disk).unwrap().len(),
            artifact.bytes,
            "the reported size is not the size on disk for {}",
            on_disk.display()
        );
        assert!(artifact.bytes > 0);
    }
    assert!(
        !result.scope.is_empty(),
        "the scope of the scores is stated"
    );

    eprintln!(
        "INTEG METRICS {} -> JPEG {} bytes: SSIMULACRA2 {ss:.2}, Butteraugli {ba:.3} \
         (3-norm {:?}), PSNR {psnr:.2} dB; scope {:?}; maps {:?}; worker {} ms, wall {wall_ms} ms",
        source.file_name().unwrap().to_string_lossy(),
        encoded_bytes,
        result
            .scores
            .iter()
            .find(|s| s.metric == MetricId::Butteraugli)
            .and_then(|s| s.secondary),
        result.scope,
        result
            .maps
            .iter()
            .map(|m| (m.kind, m.legend_min, m.legend_max))
            .collect::<Vec<_>>(),
        result.elapsed_ms,
    );
}

fn score(r: &do_types::metrics::MetricsResult, metric: MetricId) -> f64 {
    r.scores
        .iter()
        .find(|s| s.metric == metric)
        .map(|s| s.value)
        .unwrap_or_else(|| panic!("{metric:?} missing"))
}

#[test]
fn a_two_sided_target_search_through_the_app_host_returns_a_candidate_that_re_checks() {
    let Some(e) = env("target") else { return };
    let source = e.fixtures.join("photo_synthetic_1024x768.png");
    if !source.is_file() {
        eprintln!("SKIPPED: missing fixture {}", source.display());
        return;
    }

    // The two-sided case from F's first real run: a size budget *and* a quality floor, so
    // the feasible band can fall between two grid points. `do_metrics::search`'s squeeze
    // phase is what finds it; the bisection this application used to carry reported
    // `infeasible` here.
    const BUDGET: u64 = 200_000;
    const FLOOR: f64 = 70.0;
    let req = TargetSearchRequest {
        request_id: 1,
        item_id: "integ".into(),
        base_settings: settings_for(do_types::Format::Jpeg),
        constraints: TargetConstraints {
            max_bytes: Some(BUDGET),
            min_quality: Some((MetricId::Ssimulacra2, FLOOR)),
            max_candidates: 16,
            max_seconds: 600,
            basis: ComparisonBasis::CompressionOnly,
        },
    };

    // The axis check the command does before spawning its thread.
    target::axis_for(&req.base_settings).expect("JPEG quality is searchable");

    let cancel = Arc::new(AtomicBool::new(false));
    let mut measure = target::PoolMeasure::new(
        e.scheduler.clone(),
        &req,
        source.display().to_string(),
        cancel,
    );
    let started = Instant::now();
    let result = target::search(&req, &mut measure).expect("the search ran");
    let wall = started.elapsed();

    assert_eq!(result.request_id, req.request_id);
    assert!(
        !result.infeasible,
        "the search reported infeasible; candidates were {:#?}\nnotes: {:#?}",
        result
            .candidates
            .iter()
            .map(|c| (c.bytes, c.scores.first().map(|s| s.value), c.feasible))
            .collect::<Vec<_>>(),
        result.notes
    );
    let best = result.best.clone().expect("a feasible candidate");
    assert!(best.feasible);
    assert!(
        best.bytes <= BUDGET,
        "the winner is over the budget: {} > {BUDGET}",
        best.bytes
    );
    let claimed = best
        .scores
        .iter()
        .find(|s| s.metric == MetricId::Ssimulacra2)
        .expect("the floor was measured, not assumed")
        .value;
    assert!(claimed >= FLOOR, "the winner is under the floor: {claimed}");
    assert!(
        !best.cache_key.is_empty(),
        "the winner carries no cache key, so an export could never reuse its artifact"
    );

    // ---- re-check: encode the winner's settings again and measure it again -------------
    // The search reported a size and a score. Both are re-derived here from a fresh
    // preview and a fresh metrics run, so the numbers recorded in status-2026-09.md are not the
    // search's own bookkeeping quoting itself.
    let recheck = exact_preview(&e, &source, &best.settings);
    let ByteCount::Exact {
        bytes: recheck_bytes,
    } = recheck.byte_count
    else {
        panic!("the re-check preview did not produce a complete encode");
    };
    assert_eq!(
        recheck_bytes, best.bytes,
        "re-encoding the winning settings produced a different size"
    );
    assert_eq!(
        recheck.cache_key, best.cache_key,
        "the re-encode has a different cache key, so the winner's artifact is not reusable"
    );

    let request_id = e.scheduler.next_request_id();
    let (recheck_result, _) = match e
        .scheduler
        .request_now(Request::Metrics(MetricsRequest {
            request_id,
            item_id: "integ".into(),
            cache_key: recheck.cache_key.clone(),
            basis: ComparisonBasis::CompressionOnly,
            extent: AnalysisExtent::FullImage,
            metrics: vec![MetricId::Ssimulacra2],
            // The same background the search used, or the numbers are not comparable.
            background: CompositeBackground::White,
            difference_maps: Vec::new(),
            buffers: Some(buffers_of(&recheck)),
            map_amplification: None,
        }))
        .expect("the re-check metrics request reached a worker")
    {
        Response::Measured { result, artifacts } => (result, artifacts),
        other => panic!("the worker answered the re-check with {other:?}"),
    };
    let rescore = score(&recheck_result, MetricId::Ssimulacra2);
    assert!(
        (rescore - claimed).abs() < 0.01,
        "the re-measured score differs from the reported one: {rescore} vs {claimed}"
    );
    assert!(rescore >= FLOOR);

    let do_types::params::EncodeParams::Jpeg(p) = &best.settings.encode else {
        panic!("the search changed the destination format")
    };
    eprintln!(
        "INTEG TARGET {} JPEG <= {BUDGET} B and SSIMULACRA2 >= {FLOOR}: {:?} -> \
         {} bytes scoring {claimed:.2} (re-checked {recheck_bytes} bytes, {rescore:.2}); \
         {} candidates in {} ms wall; notes: {:#?}",
        source.file_name().unwrap().to_string_lossy(),
        p.quality,
        best.bytes,
        result.candidates.len(),
        wall.as_millis(),
        result.notes,
    );
    for c in &result.candidates {
        let do_types::params::EncodeParams::Jpeg(cp) = &c.settings.encode else {
            continue;
        };
        eprintln!(
            "  candidate {:?}: {} bytes, SSIMULACRA2 {:?}, feasible {}",
            cp.quality,
            c.bytes,
            c.scores
                .iter()
                .find(|s| s.metric == MetricId::Ssimulacra2)
                .map(|s| (s.value * 100.0).round() / 100.0),
            c.feasible
        );
    }
}

/// The whole UI path: an exact preview, published for the page, then a metrics request
/// carrying **only** what the page can send.
///
/// This is the defect from `docs/dev/handoffs.md` § "D2 → backend" 1. The test above sends
/// the worker's own raw scratch handles straight back to the worker, which is what
/// `target::PoolMeasure` does — so it never touched the publish step, and never saw that
/// `Publisher::display` repacks each raw block into `display-<uuid>.png`, registers *the
/// PNG*, and then deletes the raw file. Every measurement the running application asked for
/// failed with `io — could not read the pixel buffer …\<handle>`.
///
/// What is real here: the worker, the real encoders, the pinned `ssimulacra2` and
/// `butteraugli_main`, and the application's own [`PreviewHost`] — the same
/// `finish_preview` / `fill_metrics_buffers` / `finish_metrics` code the two Tauri commands
/// call. What is not: the `AppHandle`, so the event emission around them is still uncovered.
#[test]
fn metrics_through_the_app_host_work_from_what_the_page_can_actually_send() {
    let Some(e) = env("metrics-ui") else { return };
    let source = e.fixtures.join("photo_synthetic_1024x768.png");
    if !source.is_file() {
        eprintln!("SKIPPED: missing fixture {}", source.display());
        return;
    }

    // WebP q78 — the settings the same run was driven with through the real window.
    let settings = webp_q78();
    let (result, artifacts) = exact_preview_with_artifacts(&e, &source, &settings);

    // ---- the app publishes the preview for the page -------------------------------------
    let artifact_registry = parking_lot::RwLock::new(
        detail_oriented_lib::state::ArtifactRegistry::new(e.scratch.clone()),
    );
    let previews = parking_lot::Mutex::new(std::collections::HashMap::new());
    let host = PreviewHost {
        scratch: &e.scratch,
        artifacts: &artifact_registry,
        previews: &previews,
    };
    let raw_handles = [
        result.output_display.handle.clone(),
        result.reference_display.handle.clone(),
        result.original_display.handle.clone(),
    ];
    let published = host
        .finish_preview(result.clone(), &artifacts, settings.clone(), 0)
        .expect("the preview publishes");

    // The page's handles are registry tokens for PNG copies, not scratch paths. This is
    // the fact that made a page-built `MetricsBuffers` unserviceable.
    for (page, raw) in [
        (&published.output_display.handle, &raw_handles[0]),
        (&published.reference_display.handle, &raw_handles[1]),
        (&published.original_display.handle, &raw_handles[2]),
    ] {
        assert_ne!(page, raw, "the publish step did not rewrite the handle");
        let a = artifact_registry
            .read()
            .get(page)
            .expect("the page's handle resolves in the registry");
        assert_eq!(a.content_type, "image/png");
        assert!(a.path.is_file());
        assert!(
            !e.scratch.join(page).exists(),
            "a page handle must not also be a readable scratch-relative path"
        );
    }

    // ---- the request the page can build ------------------------------------------------
    // `src/store/metrics-store.ts` builds `buffers` from the `PreviewResult` it received,
    // i.e. from the published handles above. Nothing else is available to it.
    let request_id = e.scheduler.next_request_id();
    let mut req = MetricsRequest {
        request_id,
        item_id: "integ".into(),
        cache_key: published.cache_key.clone(),
        basis: ComparisonBasis::CompressionOnly,
        extent: AnalysisExtent::FullImage,
        metrics: vec![MetricId::Ssimulacra2, MetricId::Butteraugli, MetricId::Psnr],
        background: CompositeBackground::Black,
        difference_maps: vec![DifferenceMapKind::Butteraugli],
        buffers: Some(buffers_of(&published)),
        map_amplification: None,
    };

    // ---- the command fills the buffers from the memo ------------------------------------
    host.fill_metrics_buffers(&mut req)
        .expect("the memo for this cache key is the one just published");
    let filled = req.buffers.clone().expect("buffers were filled in");
    assert_eq!(
        (
            filled.output_display.handle.as_str(),
            filled.reference_display.handle.as_str(),
            filled.original_display.handle.as_str(),
        ),
        (
            raw_handles[0].as_str(),
            raw_handles[1].as_str(),
            raw_handles[2].as_str(),
        ),
        "the buffers must be the worker's own scratch-relative raw blocks"
    );
    for h in &raw_handles {
        assert!(
            e.scratch.join(h).is_file(),
            "the raw block {h} was deleted while the preview was still live; \
             this is the exact failure the page's own handles produced"
        );
    }
    assert_eq!(filled.sdr_path, SdrPathStatus::Sdr);

    // A stale cache key is refused rather than measured against different settings.
    let mut stale = req.clone();
    stale.cache_key = "not-the-current-preview".into();
    let err = host
        .fill_metrics_buffers(&mut stale)
        .expect_err("a stale cache key must be refused");
    assert_eq!(err.code, do_types::error::ErrorCode::IncompatibleParameters);

    // ---- measure ------------------------------------------------------------------------
    let started = Instant::now();
    let (measured, map_artifacts) = match e
        .scheduler
        .request_now(Request::Metrics(req))
        .expect("the metrics request reached a worker")
    {
        Response::Measured { result, artifacts } => (result, artifacts),
        other => panic!("the worker answered a metrics request with {other:?}"),
    };
    let wall_ms = started.elapsed().as_millis();

    assert_eq!(measured.scores.len(), 3, "{:#?}", measured);
    let ss = score(&measured, MetricId::Ssimulacra2);
    let ba = score(&measured, MetricId::Butteraugli);
    let psnr = score(&measured, MetricId::Psnr);
    assert!(
        (10.0..100.0).contains(&ss),
        "SSIMULACRA2 out of the plausible range for a lossy encode: {ss}"
    );
    assert!(ba > 0.0 && ba < 25.0, "Butteraugli implausible: {ba}");
    assert!((10.0..80.0).contains(&psnr), "PSNR implausible: {psnr} dB");
    for s in &measured.scores {
        assert!(!s.engine_version.is_empty(), "{s:?} carries no version");
    }

    // ---- the Butteraugli map is a real artifact, and reaches the page ---------------------
    let published_metrics = host
        .finish_metrics(measured.clone(), &map_artifacts)
        .expect("the difference map publishes");
    let map = published_metrics
        .maps
        .iter()
        .find(|m| m.kind == DifferenceMapKind::Butteraugli)
        .expect("a real Butteraugli difference map");
    assert_eq!(
        (map.display.width, map.display.height),
        (
            published.output_display.width,
            published.output_display.height
        ),
        "the map is not at the geometry that was compared"
    );
    let map_artifact = artifact_registry
        .read()
        .get(&map.display.handle)
        .expect("the map's page handle resolves");
    assert_eq!(map_artifact.content_type, "image/png");
    assert!(map_artifact.bytes > 0 && map_artifact.path.is_file());
    assert!(!map.colouring.is_empty());
    assert!(map.legend_max >= map.legend_min);

    // ---- lifecycle: a second preview releases the first one's retained raw blocks --------
    let (second, second_artifacts) = exact_preview_with_artifacts(&e, &source, &webp_q40());
    let second_raw = [
        second.output_display.handle.clone(),
        second.reference_display.handle.clone(),
        second.original_display.handle.clone(),
    ];
    host.finish_preview(second, &second_artifacts, webp_q40(), 0)
        .expect("the second preview publishes");
    for h in &raw_handles {
        assert!(
            !e.scratch.join(h).exists(),
            "a superseded preview's raw block {h} is still on disk"
        );
    }
    for h in &second_raw {
        assert!(
            e.scratch.join(h).is_file(),
            "the live preview's raw block {h} was released too early"
        );
    }

    eprintln!(
        "INTEG METRICS (UI PATH) {} -> WebP q78: SSIMULACRA2 {ss:.2}, Butteraugli {ba:.3} \
         (3-norm {:?}), PSNR {psnr:.2} dB; map {:?} legend {:.3}..{:.3}, {} bytes; \
         scope {:?}; worker {} ms, wall {wall_ms} ms",
        source.file_name().unwrap().to_string_lossy(),
        measured
            .scores
            .iter()
            .find(|s| s.metric == MetricId::Butteraugli)
            .and_then(|s| s.secondary),
        map.kind,
        map.legend_min,
        map.legend_max,
        map_artifact.bytes,
        measured.scope,
        measured.elapsed_ms,
    );
}

/// WebP at quality 78 — the settings the UI run used.
fn webp_q78() -> ExportSettings {
    webp_at(78.0)
}

fn webp_q40() -> ExportSettings {
    webp_at(40.0)
}

fn webp_at(quality: f32) -> ExportSettings {
    let mut s = settings_for(do_types::Format::Webp);
    let do_types::params::EncodeParams::Webp(p) = &mut s.encode else {
        panic!("WebP defaults are WebP parameters")
    };
    p.quality = quality;
    p.lossless = false;
    s
}

/// An exact preview, keeping the artifact table the worker sent with it.
fn exact_preview_with_artifacts(
    e: &Env,
    source: &Path,
    settings: &ExportSettings,
) -> (PreviewResult, Vec<(String, do_protocol::ArtifactRef)>) {
    let request_id = e.scheduler.next_request_id();
    let req = PreviewRequest {
        request_id,
        item_id: "integ".into(),
        settings: settings.clone(),
        fidelity: PreviewFidelity::Exact,
        frame_index: 0,
        crop: None,
        max_edge: None,
        source_path: Some(source.display().to_string()),
    };
    match e
        .scheduler
        .request_now(Request::Preview(req))
        .expect("the preview request reached a worker")
    {
        Response::Previewed { result, artifacts } => (result, artifacts),
        other => panic!("the worker answered a preview with {other:?}"),
    }
}
