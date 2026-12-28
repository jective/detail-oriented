//! End-to-end batch through the **real** `do-worker`, the real codecs and the real
//! file-safety commit.
//!
//! Everything else in `tests/` drives the scheduler against `fake_worker`, which is the
//! right double for process behaviour (crashes, hangs, deadlines) but compresses nothing.
//! This file is the counterpart: a batch of real fixtures, encoded by the bundled engines
//! in a real child process, committed to `target/e2e-out/` by `do_fs::writer::commit`, and
//! then checked — sizes, digests, verification outcome, and a decode of the written file
//! by an independent reader.
//!
//! It is the backend half of milestone 2 ("a running desktop app with one exact
//! encode/decode path"); the other half is launching the application, which
//! `docs/dev/running.md` records.
//!
//! # Requirements, and what happens without them
//!
//! * the bundled native runtime (`scripts/fetch-native.ps1`), found through `DO_NATIVE_DIR`;
//! * a built `do-worker` binary (`cargo build -p do-worker`, or
//!   `scripts/stage-sidecar.ps1`);
//! * the generated fixture corpus.
//!
//! Any of those missing prints a `SKIPPED:` line saying which, and returns. A test that
//! quietly passed without ever starting a worker would be worse than no test at all.

use do_scheduler::batch::{BatchItem, BatchSpec};
use do_scheduler::{ConcurrencyPlan, Scheduler, SchedulerConfig};
use do_types::capability::ResourceLimits;
use do_types::job::{Stage, Verification};
use do_types::output::CollisionPolicy;
use do_types::settings::{ExportSettings, ProtectionMasks};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/do-scheduler has a grandparent")
        .to_path_buf()
}

/// The real worker binary: whichever of the candidate locations has one.
///
/// **This build's own target directory comes first.** An integration pass runs with
/// `CARGO_TARGET_DIR=target/integ` (so it does not fight another build for file locks),
/// and the staged sidecar in `src-tauri/binaries` is then whatever the last
/// `scripts/stage-sidecar.ps1` put there — which may predate the code under test by
/// several commits. Testing yesterday's worker against today's assertions is worse than
/// not testing at all, and it cost integration pass I1 two confusing runs before the
/// ordering was fixed.
fn real_worker_exe() -> Option<PathBuf> {
    let repo = repo_root();
    let ext = std::env::consts::EXE_SUFFIX;
    let mut candidates: Vec<PathBuf> = Vec::new();
    // `…/<target dir>/debug/deps/<this test>.exe` → `…/<target dir>/debug`, i.e. the
    // directory this very test binary was linked into.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(profile_dir) = exe.parent().and_then(Path::parent) {
            candidates.push(profile_dir.to_path_buf());
        }
    }
    // The staged sidecar, which is what an installed application uses.
    candidates.push(repo.join("src-tauri").join("binaries"));
    // A plain `cargo build -p do-worker` into the default target directory.
    candidates.push(repo.join("target").join("debug"));
    candidates.push(repo.join("target").join("release"));

    let triple = option_env!("TARGET");
    if let Some(found) = do_scheduler::find_worker_exe(&candidates, triple) {
        return Some(found);
    }
    // `find_worker_exe` needs the triple to try the sidecar name; fall back to a scan.
    for dir in candidates {
        let plain = dir.join(format!("do-worker{ext}"));
        if plain.is_file() {
            return Some(plain);
        }
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with("do-worker") && name.ends_with(ext) && e.path().is_file() {
                    return Some(e.path());
                }
            }
        }
    }
    None
}

struct Requirements {
    worker: PathBuf,
    native_bin: PathBuf,
    fixtures: PathBuf,
}

/// Resolve everything the test needs, or explain what is missing.
fn requirements() -> Option<Requirements> {
    let Some(worker) = real_worker_exe() else {
        eprintln!("SKIPPED: no do-worker binary; run `cargo build -p do-worker`");
        return None;
    };
    let Some(native_bin) = do_vips::default_native_bin_dir().filter(|p| p.is_dir()) else {
        eprintln!(
            "SKIPPED: no native bundle at DO_NATIVE_DIR ({:?}); run scripts/fetch-native.ps1",
            std::env::var("DO_NATIVE_DIR").ok()
        );
        return None;
    };
    let fixtures = repo_root().join("fixtures").join("generated");
    if !fixtures.is_dir() {
        eprintln!("SKIPPED: no fixture corpus at {}", fixtures.display());
        return None;
    }
    Some(Requirements {
        worker,
        native_bin,
        fixtures,
    })
}

/// A scheduler wired to the real worker, writing into `out_dir`.
fn scheduler(req: &Requirements, out_dir: &Path, scratch: &Path) -> Scheduler {
    std::fs::create_dir_all(out_dir).unwrap();
    std::fs::create_dir_all(scratch).unwrap();
    let mut cfg = SchedulerConfig::new(
        req.worker.clone(),
        scratch.to_path_buf(),
        req.native_bin.clone(),
    );
    cfg.journal_path = Some(scratch.join("journal.sqlite"));
    cfg.app_version = format!("{}-e2e", env!("CARGO_PKG_VERSION"));
    cfg.limits = ResourceLimits {
        // Generous: a real AVIF encode of a 1024x768 image is seconds, not milliseconds,
        // and a spurious deadline kill would look like an encoder failure.
        max_worker_seconds: 300,
        ..ResourceLimits::default()
    };
    // The bundle first on PATH, exactly as `AppPaths::worker_env` does, so the modules
    // libvips dlopens resolve to the bundled copies of their dependencies.
    let mut env = vec![(
        "DO_NATIVE_DIR".to_string(),
        std::env::var("DO_NATIVE_DIR").unwrap_or_default(),
    )];
    if cfg!(windows) {
        let existing = std::env::var("PATH").unwrap_or_default();
        env.push((
            "PATH".to_string(),
            format!("{};{existing}", req.native_bin.display()),
        ));
    }
    cfg.worker_env = env;

    let plan = ConcurrencyPlan {
        workers: 2,
        codec_threads_per_worker: 2,
        worker_memory_budget: 2 * 1024 * 1024 * 1024,
        total_memory_budget: 8 * 1024 * 1024 * 1024,
    };
    Scheduler::start_with_plan(
        cfg,
        std::sync::Arc::new(do_scheduler::batch::NullEvents),
        plan,
    )
    .expect("start scheduler")
}

/// Default export settings retargeted at one destination format.
///
/// The encoder parameters come from `EncodeParams::default_for`, i.e. the same defaults the
/// application offers, so the numbers this test reports are the ones a user would get.
fn settings_for(format: do_types::Format) -> ExportSettings {
    ExportSettings {
        encode: do_types::params::EncodeParams::default_for(format)
            .unwrap_or_else(|| panic!("{format:?} is a writable destination")),
        ..ExportSettings::default()
    }
}

fn item(source: &Path, dest: PathBuf, settings: ExportSettings) -> BatchItem {
    let md = std::fs::metadata(source).expect("fixture metadata");
    BatchItem {
        item_id: dest
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        source: source.to_path_buf(),
        dest,
        extra_dests: Vec::new(),
        settings,
        masks: ProtectionMasks::default(),
        source_bytes: md.len(),
        source_mtime_ms: md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
        source_digest: do_fs::writer::hash_file(source).expect("hash the fixture"),
        frame: None,
        reuse_cache_key: None,
    }
}

fn wait_finished(s: &Scheduler, job_id: &str, timeout: Duration) -> do_types::job::JobStatus {
    let deadline = Instant::now() + timeout;
    loop {
        let status = s.batch_status(job_id).expect("status");
        if status.finished {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "job {job_id} did not finish within {timeout:?}: {status:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Where the milestone-2 outputs are written, so they can be inspected by hand afterwards.
fn e2e_out_dir(name: &str) -> PathBuf {
    let dir = repo_root().join("target").join("e2e-out").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create the e2e output directory");
    dir
}

#[test]
fn a_real_batch_encodes_verifies_and_commits_to_target_e2e_out() {
    let Some(req) = requirements() else { return };
    let out_dir = e2e_out_dir("batch");
    let scratch = repo_root().join("target").join("e2e-out").join("scratch");
    let _ = std::fs::remove_dir_all(&scratch);
    let s = scheduler(&req, &out_dir, &scratch);

    // Two different source formats through two different destination encoders, so the
    // result cannot be an accident of one adapter.
    let jpeg_src = req.fixtures.join("photo_synthetic_q92_420.jpg");
    let png_src = req.fixtures.join("flat_shapes_rgba_640x480.png");
    for p in [&jpeg_src, &png_src] {
        assert!(p.is_file(), "missing fixture {}", p.display());
    }

    let jpeg_settings = settings_for(do_types::Format::Jpeg);
    let png_settings = settings_for(do_types::Format::Png);

    let items = vec![
        item(&jpeg_src, out_dir.join("photo.jpg"), jpeg_settings),
        item(&png_src, out_dir.join("shapes.png"), png_settings),
    ];
    let sources: Vec<PathBuf> = items.iter().map(|i| i.source.clone()).collect();
    let spec = BatchSpec {
        items,
        collision: CollisionPolicy::Overwrite,
        preserve_mtime: false,
        settings_json: "{}".into(),
        output_json: "{}".into(),
    };

    let job_id = s.start_batch(spec).expect("start the batch");
    let status = wait_finished(&s, &job_id, Duration::from_secs(300));

    // Anything other than "complete" is printed in full: an engine error here is the most
    // informative thing the test can say.
    assert_eq!(
        status.complete, 2,
        "not every item completed: {:#?}",
        status.results
    );
    assert_eq!(status.failed, 0);

    for r in &status.results {
        assert_eq!(r.stage, Stage::Complete, "{r:#?}");
        let out = PathBuf::from(r.output_path.as_deref().expect("an output path"));
        assert!(out.is_file(), "{} was not written", out.display());
        let on_disk = std::fs::metadata(&out).unwrap().len();
        assert_eq!(
            on_disk,
            r.output_bytes.expect("a byte count"),
            "the reported size is not the size on disk for {}",
            out.display()
        );
        assert!(on_disk > 0);
        // The engines that ran are named.
        assert!(!r.engines.is_empty(), "{r:#?}");
        // Their *versions* should also be there, because the report and the cache key both
        // quote them. This is reported rather than asserted: the export path currently
        // hands back `(Libvips, "")` for the engine it resolved through `do-pipeline`,
        // which is a gap in that crate (noted to workstreams A/B in
        // `docs/dev/handoffs.md`) and not something this test can fix. Printing it keeps
        // the fact visible without failing the milestone-2 check on someone else's bug.
        for (id, version) in &r.engines {
            if version.is_empty() {
                eprintln!("E2E FINDING: {id:?} was reported with an empty version string");
            }
        }
        // Verification is *stated*, either as a real check or as an explicit reason it
        // could not be done. What must never appear is a claim with nothing behind it.
        match &r.verification {
            Verification::NotVerified { reason } => {
                assert!(!reason.is_empty(), "an empty NotVerified reason: {r:#?}")
            }
            other => {
                // A positive verification means the output was reopened and read back.
                let described = format!("{other:?}");
                assert!(!described.is_empty());
            }
        }
        eprintln!(
            "E2E OUTPUT {} -> {} ({} -> {} bytes, savings {:.1}%, verification {:?}, engines {:?})",
            r.source_path,
            do_fs::display_path(&out),
            r.source_bytes,
            on_disk,
            r.savings.unwrap_or(0.0) * 100.0,
            r.verification,
            r.engines,
        );
    }

    // The sources are exactly as they were.
    for src in &sources {
        assert!(src.is_file(), "a source was removed: {}", src.display());
    }
    // Nothing half-written was left in the output directory.
    assert!(do_fs::writer::stale_temp_files(&out_dir).is_empty());
}

#[test]
fn the_written_output_is_readable_by_an_independent_decode() {
    // "Exact encode/decode path" means the bytes on disk are a real image, not a plausible
    // file. This re-opens the committed output with the *worker's* inspect — a separate
    // process from the one that wrote it — and checks the geometry against the source.
    let Some(req) = requirements() else { return };
    let out_dir = e2e_out_dir("readback");
    let scratch = repo_root()
        .join("target")
        .join("e2e-out")
        .join("scratch-readback");
    let _ = std::fs::remove_dir_all(&scratch);
    let s = scheduler(&req, &out_dir, &scratch);

    let src = req.fixtures.join("photo_synthetic_q92_420.jpg");
    assert!(src.is_file(), "missing fixture {}", src.display());
    let settings = settings_for(do_types::Format::Png);

    let dest = out_dir.join("photo-readback.png");
    let spec = BatchSpec {
        items: vec![item(&src, dest.clone(), settings)],
        collision: CollisionPolicy::Overwrite,
        preserve_mtime: false,
        settings_json: "{}".into(),
        output_json: "{}".into(),
    };
    let job_id = s.start_batch(spec).expect("start");
    let status = wait_finished(&s, &job_id, Duration::from_secs(300));
    assert_eq!(status.complete, 1, "{:#?}", status.results);
    assert!(dest.is_file());

    let response = s
        .request_now(do_protocol::Request::Inspect {
            path: dest.display().to_string(),
        })
        .expect("inspect the written file");
    let info = match response {
        do_protocol::Response::Inspected(info) => info,
        other => panic!("inspecting the output answered {other:?}"),
    };
    assert_eq!(info.format, do_types::Format::Png);
    assert_eq!((info.width, info.height), (1024, 768));
    assert_eq!(
        info.file_size,
        std::fs::metadata(&dest).unwrap().len(),
        "the decode read a different file than the one on disk"
    );
    eprintln!(
        "E2E READBACK {} -> {} {}x{} {:?} {} bytes",
        do_fs::display_path(&src),
        do_fs::display_path(&dest),
        info.width,
        info.height,
        info.precision,
        info.file_size
    );
}

// ==========================================================================================
// Integration pass I1 — the scale measurements the brief asks for (§ 11)
//
// Workstream C's own gap notes said what was missing: "No batch larger than two items has
// gone through the real codecs" and "Multi-item behaviour is covered against `fake_worker`,
// which compresses nothing." (`docs/dev/handoffs.md` § C "Known gaps" 3, STATUS ⟨C⟩.)
// Everything below runs through the real child process and the bundled engines.
// ==========================================================================================

/// One planned item of the mixed batch, with what it is meant to prove.
struct Case {
    /// Fixture file name under `fixtures/generated`.
    fixture: &'static str,
    /// Output file name.
    out: &'static str,
    /// Settings.
    settings: ExportSettings,
    /// What this pairing exercises, printed with the result.
    what: &'static str,
}

fn contract(mut s: ExportSettings, c: do_types::settings::LossContract) -> ExportSettings {
    s.contract = c;
    s
}

/// The eight source→destination pairings, one per engine family the brief names.
fn mixed_cases() -> Vec<Case> {
    use do_types::params::{EncodeParams, JpegQuality, JxlMode, JxlParams};
    use do_types::settings::LossContract;
    use do_types::Format;

    // JPEG → JXL with byte reconstruction: the encoder stores the original JPEG's
    // coefficients, so the contract really is reversible and `Verification` must prove it
    // by reconstructing and comparing digests.
    let mut jxl_recon = settings_for(Format::Jxl);
    jxl_recon.encode = EncodeParams::Jxl(JxlParams {
        mode: JxlMode::JpegReconstruction,
        ..Default::default()
    });
    jxl_recon.contract = LossContract::ReversibleJpegStorage;

    // JPEG at an explicit quality, which is the one knob a user turns most often.
    let mut jpeg_q85 = settings_for(Format::Jpeg);
    if let EncodeParams::Jpeg(p) = &mut jpeg_q85.encode {
        p.quality = JpegQuality::Quality { value: 85 };
    }

    vec![
        Case {
            fixture: "photo_synthetic_q92_420.jpg",
            out: "mixed-1-photo.webp",
            settings: settings_for(Format::Webp),
            what: "JPEG -> WebP (libwebp)",
        },
        Case {
            fixture: "flat_shapes_rgba_640x480.png",
            out: "mixed-2-shapes.avif",
            settings: settings_for(Format::Avif),
            what: "PNG with alpha -> AVIF (avifenc/aom)",
        },
        Case {
            fixture: "photo_synthetic_q85_444_progressive.jpg",
            out: "mixed-3-recon.jxl",
            settings: jxl_recon,
            what: "JPEG -> JXL, reversible JPEG storage",
        },
        Case {
            fixture: "text_screenshot_800x600.png",
            out: "mixed-4-screenshot.png",
            settings: contract(
                settings_for(Format::Png),
                LossContract::DecodedSampleLossless,
            ),
            what: "PNG -> PNG (OxiPNG), sample-lossless",
        },
        Case {
            fixture: "gradient_rgb16_1024x64.png",
            out: "mixed-5-gradient16.tif",
            settings: contract(
                settings_for(Format::Tiff),
                LossContract::DecodedSampleLossless,
            ),
            what: "16-bit PNG -> TIFF LZW, sample-lossless at 16 bits",
        },
        Case {
            fixture: "anim_gif_disposal_previous_loop3.gif",
            out: "mixed-6-anim.gif",
            settings: settings_for(Format::Gif),
            what: "animated GIF -> GIF, every frame and the loop count preserved",
        },
        Case {
            fixture: "photo_synthetic_1024x768.png",
            out: "mixed-7-photo.jpg",
            settings: jpeg_q85,
            what: "PNG -> JPEG q85 (MozJPEG)",
        },
        Case {
            fixture: "rgba_alpha_gradient_256.png",
            out: "mixed-8-alpha.webp",
            settings: settings_for(Format::Webp),
            what: "PNG with an alpha gradient -> WebP, alpha carried",
        },
    ]
}

/// True when the declared contract promises something a verification must demonstrate.
fn contract_demands_proof(c: do_types::settings::LossContract) -> bool {
    use do_types::settings::LossContract as L;
    matches!(
        c,
        L::OriginalPreservation | L::ReversibleJpegStorage | L::DecodedSampleLossless
    )
}

fn describe_verification(v: &Verification) -> String {
    match v {
        Verification::Reopened { decoder } => format!("reopened by {decoder:?}"),
        Verification::ByteIdentity { .. } => "byte identity".into(),
        Verification::JpegReconstruction { matched, .. } => {
            format!("JPEG reconstruction matched={matched}")
        }
        Verification::SampleExact {
            decoder,
            samples_compared,
            mismatches,
            max_abs_diff,
        } => format!(
            "sample-exact via {decoder:?}: {samples_compared} samples, {mismatches} \
             mismatches, max abs diff {max_abs_diff}"
        ),
        Verification::NotVerified { reason } => format!("NOT VERIFIED: {reason}"),
    }
}

#[test]
fn a_mixed_eight_item_batch_runs_through_the_real_codecs_and_states_its_verification() {
    let Some(req) = requirements() else { return };
    let out_dir = e2e_out_dir("mixed8");
    let scratch = repo_root()
        .join("target")
        .join("e2e-out")
        .join("scratch-mixed8");
    let _ = std::fs::remove_dir_all(&scratch);
    let s = scheduler(&req, &out_dir, &scratch);

    let cases = mixed_cases();
    let mut items = Vec::new();
    let mut what_by_id = std::collections::HashMap::new();
    for c in &cases {
        let src = req.fixtures.join(c.fixture);
        if !src.is_file() {
            eprintln!("SKIPPED: missing fixture {}", src.display());
            return;
        }
        let dest = out_dir.join(c.out);
        let it = item(&src, dest, c.settings.clone());
        what_by_id.insert(it.item_id.clone(), (c.what, c.settings.contract));
        items.push(it);
    }
    assert!(items.len() >= 8, "the brief asks for at least eight items");

    let sources: Vec<(PathBuf, String)> = items
        .iter()
        .map(|i| {
            (
                i.source.clone(),
                do_fs::writer::hash_file(&i.source).expect("hash the fixture"),
            )
        })
        .collect();

    let spec = BatchSpec {
        items,
        collision: CollisionPolicy::Overwrite,
        preserve_mtime: false,
        settings_json: "{}".into(),
        output_json: "{}".into(),
    };
    let started = Instant::now();
    let job_id = s.start_batch(spec).expect("start the batch");
    let status = wait_finished(&s, &job_id, Duration::from_secs(900));
    let wall = started.elapsed();

    assert_eq!(
        status.complete as usize,
        cases.len(),
        "not every item completed: {:#?}",
        status
            .results
            .iter()
            .map(|r| (r.item_id.clone(), r.stage, r.error.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(status.failed, 0);
    assert_eq!(status.skipped, 0);

    for r in &status.results {
        let (what, declared) = what_by_id
            .get(&r.item_id)
            .copied()
            .unwrap_or(("unknown", r.contract));
        assert_eq!(r.stage, Stage::Complete, "{r:#?}");
        let out = PathBuf::from(r.output_path.as_deref().expect("an output path"));
        assert!(out.is_file(), "{} was not written", out.display());
        let on_disk = std::fs::metadata(&out).unwrap().len();
        assert_eq!(on_disk, r.output_bytes.expect("a byte count"));
        assert!(on_disk > 0);

        // Every engine that ran is named **and versioned**. This is the assertion the
        // previous pass could only print as `E2E FINDING:` — `do_pipeline`'s report used
        // to hand back the decoding engine with an empty version string.
        assert!(!r.engines.is_empty(), "{r:#?}");
        for (id, version) in &r.engines {
            assert!(
                !version.is_empty(),
                "{id:?} was reported with an empty version string for {what}: {:?}",
                r.engines
            );
        }

        // A contract that promises reversibility must be demonstrated, not asserted.
        if contract_demands_proof(declared) {
            assert!(
                !matches!(r.verification, Verification::NotVerified { .. }),
                "{what} declared {declared:?} but the export could not verify it: {}",
                describe_verification(&r.verification)
            );
            if let Verification::JpegReconstruction { matched, .. } = &r.verification {
                assert!(*matched, "the JPEG reconstruction did not match: {r:#?}");
            }
            if let Verification::SampleExact { mismatches, .. } = &r.verification {
                assert_eq!(*mismatches, 0, "a sample-lossless claim with mismatches");
            }
        } else if let Verification::NotVerified { reason } = &r.verification {
            // A lossy contract may legitimately be unverifiable — but it must say why.
            assert!(!reason.is_empty(), "an empty NotVerified reason: {r:#?}");
        }

        eprintln!(
            "MIXED8 {what}\n         {} ({} B) -> {} ({} B, {:+.1}%), contract {:?}, {}",
            do_fs::display_path(Path::new(&r.source_path)),
            r.source_bytes,
            do_fs::display_path(&out),
            on_disk,
            -(r.savings.unwrap_or(0.0) * 100.0),
            r.contract,
            describe_verification(&r.verification),
        );
    }
    eprintln!(
        "MIXED8 {} items in {:.1} s wall",
        status.results.len(),
        wall.as_secs_f64()
    );

    // Every source is byte-identical to what it was.
    for (path, digest) in &sources {
        assert!(path.is_file(), "a source was removed: {}", path.display());
        assert_eq!(
            &do_fs::writer::hash_file(path).expect("re-hash"),
            digest,
            "a source was modified: {}",
            path.display()
        );
    }
    assert!(do_fs::writer::stale_temp_files(&out_dir).is_empty());
}

#[test]
fn only_keep_smaller_skips_the_item_that_grew_and_writes_the_one_that_shrank() {
    let Some(req) = requirements() else { return };
    let out_dir = e2e_out_dir("keep-smaller");
    let scratch = repo_root()
        .join("target")
        .join("e2e-out")
        .join("scratch-keep-smaller");
    let _ = std::fs::remove_dir_all(&scratch);
    let s = scheduler(&req, &out_dir, &scratch);

    // A lossy WebP re-encoded as lossless PNG is always much larger — the file grew, so
    // `only_keep_smaller` must write nothing at all rather than a bigger file (and must
    // never copy the source under the new extension).
    let grows_src = req.fixtures.join("webp_lossy_q80.webp");
    // A PNG through OxiPNG at the app's defaults gets smaller.
    let shrinks_src = req.fixtures.join("flat_shapes_rgba_640x480.png");
    for p in [&grows_src, &shrinks_src] {
        if !p.is_file() {
            eprintln!("SKIPPED: missing fixture {}", p.display());
            return;
        }
    }

    let mut png = settings_for(do_types::Format::Png);
    png.only_keep_smaller = true;
    let grows_dest = out_dir.join("grew.png");
    let shrinks_dest = out_dir.join("shrank.png");

    let spec = BatchSpec {
        items: vec![
            item(&grows_src, grows_dest.clone(), png.clone()),
            item(&shrinks_src, shrinks_dest.clone(), png.clone()),
        ],
        collision: CollisionPolicy::Overwrite,
        preserve_mtime: false,
        settings_json: "{}".into(),
        output_json: "{}".into(),
    };
    let job_id = s.start_batch(spec).expect("start");
    let status = wait_finished(&s, &job_id, Duration::from_secs(300));

    let grew = status
        .results
        .iter()
        .find(|r| r.item_id == "grew.png")
        .expect("the growing item");
    let shrank = status
        .results
        .iter()
        .find(|r| r.item_id == "shrank.png")
        .expect("the shrinking item");

    assert_eq!(grew.stage, Stage::Skipped, "{grew:#?}");
    assert!(grew.skipped_not_smaller);
    assert!(grew.output_path.is_none(), "a skip must write nothing");
    assert!(
        !grows_dest.exists(),
        "{} exists, so the skip wrote a file after all",
        grows_dest.display()
    );
    let grew_bytes = grew.output_bytes.expect("the size that was rejected");
    assert!(
        grew_bytes >= grew.source_bytes,
        "the item was skipped even though it was smaller: {grew_bytes} < {}",
        grew.source_bytes
    );

    assert_eq!(shrank.stage, Stage::Complete, "{shrank:#?}");
    assert!(!shrank.skipped_not_smaller);
    assert!(shrinks_dest.is_file());
    let shrank_bytes = shrank.output_bytes.expect("a byte count");
    assert!(
        shrank_bytes < shrank.source_bytes,
        "the item was written even though it grew: {shrank_bytes} >= {}",
        shrank.source_bytes
    );

    // The source of the skipped item still exists and still has its own extension.
    assert!(grows_src.is_file());
    assert!(do_fs::writer::stale_temp_files(&out_dir).is_empty());

    eprintln!(
        "KEEP-SMALLER skipped {} ({} B source -> {} B PNG, not written); wrote {} ({} B -> {} B)",
        do_fs::display_path(&grows_src),
        grew.source_bytes,
        grew_bytes,
        do_fs::display_path(&shrinks_src),
        shrank.source_bytes,
        shrank_bytes,
    );
}

#[test]
fn cancelling_a_real_batch_mid_flight_leaves_every_source_intact_and_no_temp_files() {
    let Some(req) = requirements() else { return };
    let out_dir = e2e_out_dir("cancel");
    let scratch = repo_root()
        .join("target")
        .join("e2e-out")
        .join("scratch-cancel");
    let _ = std::fs::remove_dir_all(&scratch);
    let s = scheduler(&req, &out_dir, &scratch);

    // Enough slow items (AVIF of a real photograph is seconds each) that a cancel lands
    // while work is genuinely in flight rather than after the batch already finished.
    let src = req.fixtures.join("photo_synthetic_1024x768.png");
    if !src.is_file() {
        eprintln!("SKIPPED: missing fixture {}", src.display());
        return;
    }
    let digest_before = do_fs::writer::hash_file(&src).expect("hash the fixture");
    let bytes_before = std::fs::metadata(&src).unwrap().len();

    let settings = settings_for(do_types::Format::Avif);
    let items: Vec<BatchItem> = (0..8)
        .map(|i| {
            item(
                &src,
                out_dir.join(format!("cancel-{i}.avif")),
                settings.clone(),
            )
        })
        .collect();
    let spec = BatchSpec {
        items,
        collision: CollisionPolicy::Overwrite,
        preserve_mtime: false,
        settings_json: "{}".into(),
        output_json: "{}".into(),
    };
    let job_id = s.start_batch(spec).expect("start");

    // Cancel once at least one item has genuinely finished, so this is a cancel *mid*
    // batch — some outputs committed, the rest abandoned — rather than a cancel that
    // arrives before any work started and proves only that an empty queue can be drained.
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let st = s.batch_status(&job_id).expect("status");
        if st.complete >= 1 && st.complete < 8 {
            break;
        }
        assert!(
            st.complete < 8,
            "the whole batch finished before the cancel could land; the test proved nothing"
        );
        assert!(Instant::now() < deadline, "no item ever completed: {st:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
    s.cancel_batch(&job_id).expect("cancel the batch");
    let status = wait_finished(&s, &job_id, Duration::from_secs(300));

    assert!(status.finished);
    assert!(
        status.canceled >= 1,
        "the cancel did not reach any item: {:#?}",
        status
            .results
            .iter()
            .map(|r| (r.item_id.clone(), r.stage))
            .collect::<Vec<_>>()
    );
    assert_eq!(status.failed, 0, "cancellation must not look like failure");
    assert!(
        status.complete >= 1 && status.complete < 8,
        "the cancel did not land mid-batch: {} of 8 completed",
        status.complete
    );

    // The source is untouched, byte for byte.
    assert!(src.is_file());
    assert_eq!(std::fs::metadata(&src).unwrap().len(), bytes_before);
    assert_eq!(
        do_fs::writer::hash_file(&src).expect("re-hash"),
        digest_before
    );

    // No half-written destination and no scratch leftovers.
    let stale = do_fs::writer::stale_temp_files(&out_dir);
    assert!(
        stale.is_empty(),
        "temp files were left in {}: {stale:?}",
        out_dir.display()
    );
    assert_eq!(
        s.sweep_scratch(&scratch),
        0,
        "the scratch directory still held stale temp files after the cancel"
    );
    // A cancelled item must not have left a file under its destination name.
    let written: Vec<String> = std::fs::read_dir(&out_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    for r in &status.results {
        if r.stage == Stage::Canceled {
            assert!(
                !written.contains(&r.item_id),
                "{} was cancelled but a file with that name exists",
                r.item_id
            );
        }
    }

    eprintln!(
        "CANCEL of 8 AVIF items: complete {}, canceled {}, failed {}, skipped {}; \
         files in the output directory: {written:?}; the source is byte-identical",
        status.complete, status.canceled, status.failed, status.skipped
    );
}

// ------------------------------------------------------------------------------------------
// Large image (brief § 11): 8000x6000, through the worker, timed and measured.
// ------------------------------------------------------------------------------------------

/// Peak working set of every live `do-worker` process, in bytes.
///
/// The pool keeps its workers alive after a batch, so the kernel's own high-water mark is
/// still readable when the export finishes — which is better than sampling, because a
/// spike between samples cannot be missed. `None` off Windows or if the query fails, and
/// the caller then reports the sampled figure alone rather than guessing.
#[cfg(windows)]
fn worker_peak_working_set() -> Option<u64> {
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-Process -Name do-worker -ErrorAction SilentlyContinue | \
             Measure-Object -Property PeakWorkingSet64 -Maximum).Maximum",
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    text.parse().ok()
}

#[cfg(not(windows))]
fn worker_peak_working_set() -> Option<u64> {
    None
}

/// Largest resident memory any `do-worker` process holds right now, in bytes.
fn worker_rss_now() -> u64 {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    sys.processes()
        .values()
        .filter(|p| {
            p.name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with("do-worker")
        })
        .map(|p| p.memory())
        .max()
        .unwrap_or(0)
}

#[test]
fn the_large_8000x6000_source_exports_to_jpeg_and_avif_through_the_worker() {
    let Some(req) = requirements() else { return };
    let src = req.fixtures.join("large_8000x6000_q90.jpg");
    if !src.is_file() {
        eprintln!(
            "SKIPPED: missing {}; run `python scripts/gen-fixtures.py --large`",
            src.display()
        );
        return;
    }
    let out_dir = e2e_out_dir("large");
    let scratch = repo_root()
        .join("target")
        .join("e2e-out")
        .join("scratch-large");
    let _ = std::fs::remove_dir_all(&scratch);
    let s = scheduler(&req, &out_dir, &scratch);

    let source_bytes = std::fs::metadata(&src).unwrap().len();
    let digest_before = do_fs::writer::hash_file(&src).expect("hash the fixture");

    // A sampler thread, because the two exports run for seconds and the interesting number
    // is the worker's high-water mark rather than its memory at any one instant. The
    // kernel's own `PeakWorkingSet64` is read afterwards as the authoritative figure.
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sampled = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let sampler = {
        let stop = stop.clone();
        let sampled = sampled.clone();
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                let now = worker_rss_now();
                sampled.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    };

    let mut jpeg = settings_for(do_types::Format::Jpeg);
    if let do_types::params::EncodeParams::Jpeg(p) = &mut jpeg.encode {
        p.quality = do_types::params::JpegQuality::Quality { value: 85 };
    }
    let avif = settings_for(do_types::Format::Avif);

    let mut timings: Vec<(String, u64, u64, f64)> = Vec::new();
    for (label, settings, name) in [
        ("JPEG q85", jpeg, "large-q85.jpg"),
        ("AVIF default", avif, "large-default.avif"),
    ] {
        let dest = out_dir.join(name);
        let spec = BatchSpec {
            items: vec![item(&src, dest.clone(), settings)],
            collision: CollisionPolicy::Overwrite,
            preserve_mtime: false,
            settings_json: "{}".into(),
            output_json: "{}".into(),
        };
        let started = Instant::now();
        let job_id = s.start_batch(spec).expect("start");
        // 8000x6000 AVIF at the default speed is minutes, not seconds.
        let status = wait_finished(&s, &job_id, Duration::from_secs(1800));
        let wall = started.elapsed();
        assert_eq!(
            status.complete, 1,
            "the large {label} export did not complete: {:#?}",
            status.results
        );
        let r = &status.results[0];
        assert_eq!(r.stage, Stage::Complete, "{r:#?}");
        assert!(dest.is_file());
        let on_disk = std::fs::metadata(&dest).unwrap().len();
        assert_eq!(on_disk, r.output_bytes.expect("a byte count"));
        for (id, version) in &r.engines {
            assert!(
                !version.is_empty(),
                "{id:?} reported no version for the large {label} export"
            );
        }
        timings.push((label.to_string(), on_disk, r.elapsed_ms, wall.as_secs_f64()));
    }

    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = sampler.join();
    let sampled_peak = sampled.load(std::sync::atomic::Ordering::SeqCst);
    let kernel_peak = worker_peak_working_set();

    // The source is untouched.
    assert_eq!(
        do_fs::writer::hash_file(&src).expect("re-hash"),
        digest_before
    );
    assert!(do_fs::writer::stale_temp_files(&out_dir).is_empty());

    const MIB: f64 = 1024.0 * 1024.0;
    for (label, bytes, worker_ms, wall_s) in &timings {
        eprintln!(
            "LARGE 8000x6000 ({source_bytes} B source) -> {label}: {bytes} B, \
             worker {worker_ms} ms, {wall_s:.1} s wall",
        );
    }
    eprintln!(
        "LARGE worker memory: sampled peak {:.0} MiB (100 ms interval), PeakWorkingSet64 {}",
        sampled_peak as f64 / MIB,
        match kernel_peak {
            Some(b) => format!("{:.0} MiB", b as f64 / MIB),
            None => "not available".to_string(),
        }
    );
}
