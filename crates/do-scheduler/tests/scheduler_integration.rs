//! End-to-end tests of the scheduler against a real child process.
//!
//! The child is `examples/fake_worker.rs` (source in `tests/fake_worker.rs`), which speaks
//! the real frame protocol and can be told to be slow, to crash, to hang, to ignore
//! cancellation or to produce an artifact of a chosen size. Everything here therefore
//! exercises process spawning, pipes, deadlines, kills and respawn — not an in-process
//! stub.

use do_scheduler::batch::{BatchItem, BatchSpec, EventSink};
use do_scheduler::journal::{Journal, JournalItem};
use do_scheduler::{ConcurrencyPlan, Scheduler, SchedulerConfig};
use do_types::capability::ResourceLimits;
use do_types::job::{ItemResult, ProgressEvent, Stage};
use do_types::output::CollisionPolicy;
use do_types::project::ItemReloadStatus;
use do_types::queue::ReportFormat;
use do_types::settings::{ExportSettings, ProtectionMasks};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

// ---------------------------------------------------------------------------------------
// harness
// ---------------------------------------------------------------------------------------

/// Locate the `fake_worker` example binary next to this test binary.
fn fake_worker_exe() -> PathBuf {
    let mut dir = std::env::current_exe().expect("current_exe");
    dir.pop(); // the test executable's file name
    if dir.file_name().map(|n| n == "deps").unwrap_or(false) {
        dir.pop(); // target/<profile>
    }
    let candidate = dir
        .join("examples")
        .join(format!("fake_worker{}", std::env::consts::EXE_SUFFIX));
    assert!(
        candidate.is_file(),
        "the fake worker was not built at {}. Run:\n  \
         cargo build -p do-scheduler --example fake_worker",
        candidate.display()
    );
    candidate
}

#[derive(Default)]
struct Recorded {
    progress: Vec<ProgressEvent>,
    results: Vec<ItemResult>,
}

/// Event sink that records everything, so tests can assert on ordering and outcomes.
#[derive(Default, Clone)]
struct RecordingEvents(Arc<Mutex<Recorded>>);

impl RecordingEvents {
    fn progress(&self) -> Vec<ProgressEvent> {
        lock(&self.0).progress.clone()
    }
    fn results(&self) -> Vec<ItemResult> {
        lock(&self.0).results.clone()
    }
}

impl EventSink for RecordingEvents {
    fn progress(&self, event: ProgressEvent) {
        lock(&self.0).progress.push(event);
    }
    fn item_result(&self, result: ItemResult) {
        lock(&self.0).results.push(result);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    src_dir: PathBuf,
    out_dir: PathBuf,
    scratch: PathBuf,
    journal_path: PathBuf,
    scheduler: Scheduler,
    events: RecordingEvents,
}

/// Build a scheduler whose pool runs the fake worker with `env` applied.
///
/// The environment reaches the child through `SchedulerConfig::worker_env`, **not** through
/// `std::env::set_var`. That distinction is load-bearing: cargo runs these tests as parallel
/// threads of one process, so a global `set_var("FAKE_HELLO", "none")` would make every
/// other test's worker refuse to handshake. Per-spawn environment keeps each scenario
/// isolated, and it is also how the real app configures a worker.
fn harness(workers: usize, max_worker_seconds: u32, env: &[(&str, &str)]) -> Harness {
    let dir = tempfile::tempdir().expect("tempdir");
    let src_dir = dir.path().join("src");
    let out_dir = dir.path().join("out");
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    let journal_path = dir.path().join("journal.sqlite");

    let limits = ResourceLimits {
        max_worker_seconds,
        ..ResourceLimits::default()
    };
    let mut cfg = SchedulerConfig::new(
        fake_worker_exe(),
        scratch.clone(),
        dir.path().join("native"),
    );
    cfg.journal_path = Some(journal_path.clone());
    cfg.limits = limits;
    cfg.app_version = "0.1.0-test".into();
    cfg.worker_env = env
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();

    let events = RecordingEvents::default();
    let plan = ConcurrencyPlan {
        workers,
        codec_threads_per_worker: 1,
        worker_memory_budget: 512 * 1024 * 1024,
        total_memory_budget: 4 * 1024 * 1024 * 1024,
    };
    let scheduler =
        Scheduler::start_with_plan(cfg, Arc::new(events.clone()), plan).expect("start scheduler");

    Harness {
        _dir: dir,
        src_dir,
        out_dir,
        scratch,
        journal_path,
        scheduler,
        events,
    }
}

impl Harness {
    fn source(&self, name: &str, bytes: usize) -> PathBuf {
        let p = self.src_dir.join(name);
        let data: Vec<u8> = (0..bytes).map(|i| (i % 253) as u8).collect();
        std::fs::write(&p, data).unwrap();
        p
    }

    fn item(&self, name: &str, bytes: usize) -> BatchItem {
        let source = self.source(name, bytes);
        let md = std::fs::metadata(&source).unwrap();
        BatchItem {
            item_id: format!("item-{name}"),
            source: source.clone(),
            dest: self.out_dir.join(format!("{name}.out")),
            extra_dests: vec![],
            settings: ExportSettings::default(),
            masks: ProtectionMasks::default(),
            source_bytes: md.len(),
            source_mtime_ms: mtime_ms(&source),
            source_digest: do_fs::writer::hash_file(&source).unwrap(),
            frame: None,
            reuse_cache_key: None,
        }
    }

    fn spec(&self, items: Vec<BatchItem>) -> BatchSpec {
        BatchSpec {
            items,
            collision: CollisionPolicy::Skip,
            preserve_mtime: false,
            settings_json: serde_json::to_string(&ExportSettings::default()).unwrap(),
            output_json: serde_json::to_string(&do_types::output::OutputSettings::default())
                .unwrap(),
        }
    }

    fn wait_finished(&self, job_id: &str, timeout: Duration) -> do_types::job::JobStatus {
        let deadline = Instant::now() + timeout;
        loop {
            let s = self.scheduler.batch_status(job_id).expect("status");
            if s.finished {
                return s;
            }
            assert!(
                Instant::now() < deadline,
                "job {job_id} did not finish within {timeout:?}: {s:?}"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn mtime_ms(p: &Path) -> u64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------------------

#[test]
fn a_probe_reaches_the_real_child_process() {
    let h = harness(1, 30, &[]);
    let r = h
        .scheduler
        .request_now(do_protocol::Request::Probe)
        .expect("probe");
    match r {
        do_protocol::Response::Capabilities { registry_json } => {
            assert_eq!(registry_json, "{\"fake\":true}")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(h.scheduler.pool_stats().spawned, 1);
    assert_eq!(h.scheduler.pool_stats().completed, 1);
}

#[test]
fn start_batch_returns_a_job_id_promptly_even_when_the_worker_is_slow() {
    let h = harness(1, 30, &[("FAKE_EXPORT_DELAY_MS", "3000")]);
    let spec = h.spec(vec![h.item("a", 1000), h.item("b", 1000)]);
    let t0 = Instant::now();
    let job_id = h.scheduler.start_batch(spec).expect("start");
    let elapsed = t0.elapsed();
    assert!(!job_id.is_empty());
    assert!(
        elapsed < Duration::from_millis(500),
        "start_batch took {elapsed:?}; it must not wait for any work"
    );
    // The job is immediately addressable.
    let s = h.scheduler.batch_status(&job_id).unwrap();
    assert_eq!(s.total, 2);
    assert!(!s.finished);
    h.scheduler.cancel_batch(&job_id).unwrap();
    h.wait_finished(&job_id, Duration::from_secs(20));
}

#[test]
fn a_clean_batch_writes_every_output_and_keeps_every_source() {
    let h = harness(2, 30, &[("FAKE_SIZE_RATIO", "0.5"), ("FAKE_PROGRESS", "1")]);
    let items = vec![h.item("a", 1000), h.item("b", 2000), h.item("c", 3000)];
    let sources: Vec<PathBuf> = items.iter().map(|i| i.source.clone()).collect();
    let job_id = h.scheduler.start_batch(h.spec(items)).unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(30));

    assert_eq!(status.total, 3);
    assert_eq!(status.complete, 3, "{:?}", status.results);
    assert_eq!(status.failed, 0);
    assert!(status.active.is_empty());

    for (name, src_bytes) in [("a", 1000u64), ("b", 2000), ("c", 3000)] {
        let out = h.out_dir.join(format!("{name}.out"));
        assert!(out.is_file(), "{} missing", out.display());
        assert_eq!(std::fs::metadata(&out).unwrap().len(), src_bytes / 2);
    }
    for s in &sources {
        assert!(s.is_file(), "a source was removed: {}", s.display());
    }
    // Savings are computed from real byte counts.
    for r in &status.results {
        assert!((r.savings.unwrap() - 0.5).abs() < 1e-6, "{r:?}");
        assert_eq!(r.output_bytes.unwrap() * 2, r.source_bytes);
    }
    // No temp files left behind anywhere.
    assert!(do_fs::writer::stale_temp_files(&h.out_dir).is_empty());
}

#[test]
fn the_metadata_report_from_the_export_reaches_the_item_result() {
    // The metadata inspector renders what the *backend* actually did to each field, not
    // what the policy intended. That report is produced by the export and has to survive
    // the whole journey: worker response -> place_export -> ItemResult -> journal.
    let h = harness(
        1,
        30,
        &[("FAKE_METADATA_DROP", "GPSLatitude,GPSLongitude,Artist")],
    );
    let job_id = h
        .scheduler
        .start_batch(h.spec(vec![h.item("a", 1000)]))
        .unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(30));
    assert_eq!(status.complete, 1, "{:?}", status.results);

    let r = &status.results[0];
    let fields: Vec<&str> = r
        .metadata_changes
        .iter()
        .map(|c| c.field.as_str())
        .collect();
    assert_eq!(fields, vec!["GPSLatitude", "GPSLongitude", "Artist"]);
    assert!(r
        .metadata_changes
        .iter()
        .all(|c| c.action == do_types::metadata::MetadataAction::Dropped && c.block == "EXIF"));

    // …and it is still there after a round trip through the journal, which is what the
    // history view reads.
    let journalled = h
        .scheduler
        .journal_list()
        .unwrap()
        .into_iter()
        .find(|j| j.job_id == job_id)
        .expect("the job is in the journal");
    assert_eq!(
        journalled.results[0].metadata_changes.len(),
        3,
        "{:?}",
        journalled.results[0]
    );
}

#[test]
fn an_item_that_wrote_nothing_reports_no_metadata_changes() {
    // Nothing was written, so there is nothing to have changed. An inherited report here
    // would tell the user fields were dropped from a file that does not exist.
    let h = harness(
        1,
        30,
        &[
            ("FAKE_METADATA_DROP", "GPSLatitude"),
            ("FAKE_SIZE_RATIO", "2.0"),
        ],
    );
    let mut item = h.item("a", 1000);
    item.settings.only_keep_smaller = true;
    let job_id = h.scheduler.start_batch(h.spec(vec![item])).unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(30));
    assert_eq!(status.skipped, 1, "{:?}", status.results);
    assert!(status.results[0].skipped_not_smaller);
    assert!(
        status.results[0].metadata_changes.is_empty(),
        "{:?}",
        status.results[0].metadata_changes
    );
}

#[test]
fn progress_events_have_unique_monotonic_sequence_numbers_in_delivery_order() {
    let h = harness(2, 30, &[("FAKE_PROGRESS", "1")]);
    let items = (0..6)
        .map(|i| h.item(&format!("i{i}"), 500 + i * 10))
        .collect();
    let job_id = h.scheduler.start_batch(h.spec(items)).unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(30));

    let events = h.events.progress();
    assert!(events.len() >= 6, "{} events", events.len());
    assert!(events.iter().all(|e| e.job_id == job_id));

    let seqs: Vec<u64> = events.iter().map(|e| e.seq).collect();
    let unique: HashSet<u64> = seqs.iter().copied().collect();
    assert_eq!(unique.len(), seqs.len(), "duplicate sequence numbers");
    assert_eq!(*seqs.first().unwrap(), 1, "the first event must be seq 1");
    for w in seqs.windows(2) {
        assert!(
            w[1] > w[0],
            "events were delivered out of order: {} then {}",
            w[0],
            w[1]
        );
    }
    assert_eq!(*seqs.last().unwrap(), status.last_seq);

    // Every item reached a terminal stage exactly once.
    let results = h.events.results();
    assert_eq!(results.len(), 6);
    assert!(results.iter().all(|r| r.stage == Stage::Complete));
}

#[test]
fn cancelling_a_batch_stops_queued_work_immediately_and_writes_nothing() {
    let h = harness(1, 60, &[("FAKE_EXPORT_DELAY_MS", "4000")]);
    let items = (0..8).map(|i| h.item(&format!("c{i}"), 1000)).collect();
    let job_id = h.scheduler.start_batch(h.spec(items)).unwrap();

    std::thread::sleep(Duration::from_millis(300));
    let t0 = Instant::now();
    h.scheduler.cancel_batch(&job_id).unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(30));
    let cancel_time = t0.elapsed();

    assert!(
        cancel_time < Duration::from_secs(10),
        "cancellation took {cancel_time:?}"
    );
    assert_eq!(status.total, 8);
    assert_eq!(status.complete, 0, "{:?}", status.results);
    assert_eq!(status.canceled + status.failed, 8);
    assert!(status.canceled >= 7, "{:?}", status);

    let written: Vec<_> = std::fs::read_dir(&h.out_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(written.is_empty(), "cancellation wrote files: {written:?}");
}

#[test]
fn a_crashing_worker_costs_one_item_and_is_replaced_automatically() {
    let d = tempfile::tempdir().unwrap();
    let marker = d.path().join("crashed-once");
    let h = harness(1, 30, &[("FAKE_CRASH_ONCE", &marker.display().to_string())]);
    let items = (0..4).map(|i| h.item(&format!("k{i}"), 1000)).collect();
    let job_id = h.scheduler.start_batch(h.spec(items)).unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(60));

    assert_eq!(status.total, 4);
    assert_eq!(status.failed, 1, "{:?}", status.results);
    assert_eq!(status.complete, 3, "{:?}", status.results);

    let failed = status
        .results
        .iter()
        .find(|r| r.stage == Stage::Failed)
        .unwrap();
    let err = failed.error.as_ref().unwrap();
    assert_eq!(err.code, do_types::ErrorCode::WorkerCrashed);
    // The worker's own stderr is quoted in the diagnostic detail.
    assert!(
        err.detail
            .as_deref()
            .unwrap_or("")
            .contains("crashing once"),
        "{:?}",
        err.detail
    );
    // The failed item wrote nothing; the others did.
    assert!(failed.output_path.is_none());

    let stats = h.scheduler.pool_stats();
    assert!(stats.deaths >= 1, "{stats:?}");
    assert!(stats.respawns >= 1, "{stats:?}");
    assert!(marker.exists());
}

#[test]
fn a_wedged_worker_is_killed_when_the_request_deadline_passes() {
    // One-second deadline; the fake worker never answers for "hang".
    let h = harness(1, 1, &[("FAKE_HANG_CONTAINS", "hang")]);
    let items = vec![h.item("hang-me", 1000), h.item("fine", 1000)];
    let job_id = h.scheduler.start_batch(h.spec(items)).unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(60));

    assert_eq!(status.total, 2);
    assert_eq!(status.failed, 1, "{:?}", status.results);
    assert_eq!(status.complete, 1, "{:?}", status.results);
    let failed = status
        .results
        .iter()
        .find(|r| r.stage == Stage::Failed)
        .unwrap();
    let err = failed.error.as_ref().unwrap();
    assert_eq!(err.code, do_types::ErrorCode::WorkerCrashed);
    assert!(
        err.message.contains("longer than 1 second"),
        "{}",
        err.message
    );
    // The second item ran in a replacement process.
    assert!(h.scheduler.pool_stats().respawns >= 1);
    assert!(h.out_dir.join("fine.out").is_file());
}

#[test]
fn a_worker_that_ignores_cancellation_is_terminated_after_the_grace_period() {
    let h = harness(
        1,
        120,
        &[
            ("FAKE_EXPORT_DELAY_MS", "60000"),
            ("FAKE_IGNORE_CANCEL", "1"),
        ],
    );
    let job_id = h
        .scheduler
        .start_batch(h.spec(vec![h.item("stubborn", 1000)]))
        .unwrap();
    std::thread::sleep(Duration::from_millis(400));
    let t0 = Instant::now();
    h.scheduler.cancel_batch(&job_id).unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(60));
    let elapsed = t0.elapsed();

    assert_eq!(status.complete, 0);
    assert_eq!(status.canceled, 1, "{:?}", status.results);
    // The cooperative grace period is 5 s; it must not take the 60 s the worker wanted.
    assert!(
        elapsed < Duration::from_secs(30),
        "termination took {elapsed:?}"
    );
    assert!(h.scheduler.pool_stats().deaths >= 1);
    assert!(std::fs::read_dir(&h.out_dir).unwrap().next().is_none());
}

#[test]
fn pause_stops_between_files_and_resume_continues() {
    let h = harness(1, 60, &[("FAKE_EXPORT_DELAY_MS", "250")]);
    let items = (0..6).map(|i| h.item(&format!("p{i}"), 800)).collect();
    let job_id = h.scheduler.start_batch(h.spec(items)).unwrap();

    h.scheduler.pause_batch(&job_id).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let paused = h.scheduler.batch_status(&job_id).unwrap();
    assert!(paused.paused, "the status must say so honestly");
    assert!(!paused.finished);
    assert!(
        paused.complete <= 1,
        "pause must stop between files, not start new ones: {paused:?}"
    );

    h.scheduler.resume_batch(&job_id).unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(60));
    assert_eq!(status.complete, 6, "{:?}", status.results);
    assert!(!status.paused);
}

#[test]
fn retry_failed_reruns_only_the_failures() {
    let h = harness(1, 30, &[("FAKE_FAIL_CONTAINS", "bad")]);
    let items = vec![
        h.item("good1", 1000),
        h.item("bad1", 1000),
        h.item("good2", 1000),
        h.item("bad2", 1000),
    ];
    let job_id = h.scheduler.start_batch(h.spec(items)).unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(30));
    assert_eq!(status.complete, 2, "{:?}", status.results);
    assert_eq!(status.failed, 2);

    let good1 = h.out_dir.join("good1.out");
    let before = (
        std::fs::read(&good1).unwrap(),
        std::fs::metadata(&good1).unwrap().modified().unwrap(),
    );

    let retry_id = h.scheduler.retry_failed(&job_id).unwrap();
    assert_ne!(retry_id, job_id);
    let retry = h.wait_finished(&retry_id, Duration::from_secs(30));
    assert_eq!(retry.total, 2, "only the failed items are retried");
    let retried: HashSet<&str> = retry.results.iter().map(|r| r.item_id.as_str()).collect();
    assert_eq!(
        retried,
        HashSet::from(["item-bad1", "item-bad2"]),
        "{retried:?}"
    );

    // The successful outputs were not rewritten.
    let after = (
        std::fs::read(&good1).unwrap(),
        std::fs::metadata(&good1).unwrap().modified().unwrap(),
    );
    assert_eq!(before.0, after.0);
    assert_eq!(before.1, after.1);
}

#[test]
fn retry_failed_refuses_when_nothing_failed() {
    let h = harness(1, 30, &[]);
    let job_id = h
        .scheduler
        .start_batch(h.spec(vec![h.item("only", 100)]))
        .unwrap();
    h.wait_finished(&job_id, Duration::from_secs(30));
    let e = h.scheduler.retry_failed(&job_id).unwrap_err();
    assert_eq!(e.code, do_types::ErrorCode::PreflightRejected);
}

#[test]
fn only_keep_smaller_skips_outputs_that_are_not_smaller_and_never_renames_the_source() {
    // The fake worker produces an artifact 1.5× the source size.
    let h = harness(1, 30, &[("FAKE_SIZE_RATIO", "1.5")]);
    let mut item = h.item("grew", 1000);
    item.settings.only_keep_smaller = true;
    // Convert to a different format so the "respects format conversion" rule is in play:
    // the source stays PNG-named, the destination would have been AVIF.
    item.settings.encode = do_types::params::EncodeParams::Avif(Default::default());

    let job_id = h.scheduler.start_batch(h.spec(vec![item])).unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(30));

    assert_eq!(status.skipped, 1, "{:?}", status.results);
    assert_eq!(status.complete, 0);
    let r = &status.results[0];
    assert!(r.skipped_not_smaller);
    assert_eq!(r.stage, Stage::Skipped);
    assert_eq!(r.output_bytes, Some(1500));
    assert!(r.savings.unwrap() < 0.0, "savings may be negative");
    assert_eq!(r.output_format, do_types::Format::Avif);
    // Nothing was written: in particular the source bytes were NOT copied under the new
    // extension, which is the failure mode the brief calls out.
    assert!(std::fs::read_dir(&h.out_dir).unwrap().next().is_none());
    assert!(h.src_dir.join("grew").is_file());
}

#[test]
fn only_keep_smaller_writes_when_the_output_really_is_smaller() {
    let h = harness(1, 30, &[("FAKE_SIZE_RATIO", "0.25")]);
    let mut item = h.item("shrank", 2000);
    item.settings.only_keep_smaller = true;
    let job_id = h.scheduler.start_batch(h.spec(vec![item])).unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(30));
    assert_eq!(status.complete, 1, "{:?}", status.results);
    assert!(!status.results[0].skipped_not_smaller);
    assert_eq!(
        std::fs::metadata(h.out_dir.join("shrank.out"))
            .unwrap()
            .len(),
        500
    );
}

#[test]
fn the_skip_collision_policy_leaves_an_existing_file_alone() {
    let h = harness(1, 30, &[]);
    let existing = h.out_dir.join("taken.out");
    std::fs::write(&existing, b"do not touch me").unwrap();
    let job_id = h
        .scheduler
        .start_batch(h.spec(vec![h.item("taken", 1000)]))
        .unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(30));
    assert_eq!(status.skipped, 1, "{:?}", status.results);
    assert!(!status.results[0].skipped_not_smaller);
    assert_eq!(std::fs::read(&existing).unwrap(), b"do not touch me");
}

#[test]
fn extra_outputs_beyond_the_planned_destinations_fail_loudly() {
    let h = harness(1, 30, &[("FAKE_EXTRA", "2")]);
    // No extra_dests planned, but the worker returns two extra artifacts.
    let job_id = h
        .scheduler
        .start_batch(h.spec(vec![h.item("multi", 1000)]))
        .unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(30));
    assert_eq!(status.failed, 1, "{:?}", status.results);
    let e = status.results[0].error.as_ref().unwrap();
    assert_eq!(e.code, do_types::ErrorCode::PreflightRejected);
    assert!(e.detail.as_deref().unwrap_or("").contains("{index}"));
}

#[test]
fn extra_outputs_are_written_when_destinations_were_planned() {
    let h = harness(1, 30, &[("FAKE_EXTRA", "2")]);
    let mut item = h.item("frames", 1000);
    item.extra_dests = vec![
        h.out_dir.join("frames-1.out"),
        h.out_dir.join("frames-2.out"),
    ];
    let job_id = h.scheduler.start_batch(h.spec(vec![item])).unwrap();
    let status = h.wait_finished(&job_id, Duration::from_secs(30));
    assert_eq!(status.complete, 1, "{:?}", status.results);
    assert!(h.out_dir.join("frames-1.out").is_file());
    assert!(h.out_dir.join("frames-2.out").is_file());
    assert!(status.results[0]
        .changes
        .entries
        .iter()
        .any(|c| c.summary.contains("additional file")));
}

#[test]
fn the_journal_survives_the_session_and_resume_revalidates_every_source() {
    let h = harness(1, 30, &[]);

    // Simulate an app that was killed half way: a job whose first item has a result and
    // whose other two do not.
    let a = h.source("r-a", 1000);
    let b = h.source("r-b", 1000);
    let c = h.source("r-c", 1000);
    let journal_items: Vec<JournalItem> = [&a, &b, &c]
        .iter()
        .enumerate()
        .map(|(i, p)| JournalItem {
            item_id: format!("resume-{i}"),
            source_path: (*p).clone(),
            dest_path: h.out_dir.join(format!("resume-{i}.out")),
            extra_dests: vec![],
            source_bytes: std::fs::metadata(p).unwrap().len(),
            source_mtime_ms: mtime_ms(p),
            source_digest: do_fs::writer::hash_file(p).unwrap(),
            settings_json: serde_json::to_string(&ExportSettings::default()).unwrap(),
            masks_json: serde_json::to_string(&ProtectionMasks::default()).unwrap(),
        })
        .collect();

    {
        let mut j = Journal::open(&h.journal_path).expect("open journal");
        j.begin_job(
            "interrupted",
            &journal_items,
            &serde_json::to_string(&ExportSettings::default()).unwrap(),
            &serde_json::to_string(&do_types::output::OutputSettings::default()).unwrap(),
            "1 worker × 1 codec thread",
        )
        .unwrap();
        let mut done = do_types::job::ItemResult {
            item_id: "resume-0".into(),
            stage: Stage::Complete,
            source_path: a.display().to_string(),
            output_path: Some(h.out_dir.join("resume-0.out").display().to_string()),
            source_bytes: 1000,
            output_bytes: Some(500),
            savings: Some(0.5),
            output_format: do_types::Format::Jpeg,
            engines: vec![],
            contract: do_types::settings::LossContract::VisuallySimilarLossy,
            verification: do_types::job::Verification::NotVerified {
                reason: "test".into(),
            },
            changes: Default::default(),
            error: None,
            elapsed_ms: 1,
            skipped_not_smaller: false,
            metadata_changes: Vec::new(),
        };
        done.savings = Some(0.5);
        j.record_result("interrupted", &done).unwrap();
    }

    // Change one of the remaining sources: it must be reported, not silently re-encoded.
    std::fs::write(&c, b"this file is different now").unwrap();

    let (new_job, report) = h
        .scheduler
        .resume_from_journal("interrupted")
        .expect("resume");
    let statuses: std::collections::HashMap<&str, ItemReloadStatus> = report
        .items
        .iter()
        .map(|(id, s)| (id.as_str(), *s))
        .collect();
    assert_eq!(statuses.get("resume-1"), Some(&ItemReloadStatus::Unchanged));
    assert_eq!(statuses.get("resume-2"), Some(&ItemReloadStatus::Changed));
    assert!(!statuses.contains_key("resume-0"), "already finished");
    assert!(report.warnings.iter().any(|w| w.contains("changed")));

    let status = h.wait_finished(&new_job, Duration::from_secs(30));
    assert_eq!(status.total, 1, "only the unchanged item is resumed");
    assert_eq!(status.complete, 1, "{:?}", status.results);
    assert!(h.out_dir.join("resume-1.out").is_file());
    assert!(
        !h.out_dir.join("resume-2.out").exists(),
        "the changed source must not have been processed"
    );
    let _ = b;
}

#[test]
fn resuming_a_job_with_nothing_left_is_refused() {
    let h = harness(1, 30, &[]);
    let job_id = h
        .scheduler
        .start_batch(h.spec(vec![h.item("done", 100)]))
        .unwrap();
    h.wait_finished(&job_id, Duration::from_secs(30));
    let e = h.scheduler.resume_from_journal(&job_id).unwrap_err();
    assert_eq!(e.code, do_types::ErrorCode::PreflightRejected);
}

#[test]
fn the_journal_list_reports_finished_jobs_with_their_results() {
    let h = harness(1, 30, &[]);
    let job_id = h
        .scheduler
        .start_batch(h.spec(vec![h.item("listed", 400)]))
        .unwrap();
    h.wait_finished(&job_id, Duration::from_secs(30));
    let list = h.scheduler.journal_list().unwrap();
    let entry = list.iter().find(|s| s.job_id == job_id).expect("in list");
    assert!(entry.finished);
    assert_eq!(entry.total, 1);
    assert_eq!(entry.complete, 1);
    assert!(!h.scheduler.journal_is_memory_only());
}

#[test]
fn the_csv_report_neutralises_a_formula_in_a_real_file_name() {
    let h = harness(1, 30, &[]);
    // A file name a spreadsheet would execute. `=` and `+` are legal in file names on both
    // Windows and Unix, so this is a real input, not a contrived string. (`|` is *not* legal
    // on Windows, so the classic `=cmd|'/c calc'!A1` payload cannot be a real file here; the
    // formula leader is what matters and `=` carries it.)
    let mut item = h.item("=cmd+calc", 800);
    // The item id is user-reachable too: a project file the user edited or was sent
    // supplies it verbatim, and it is the *first* column, so it starts a line.
    item.item_id = "=cmd+calc".into();
    let job_id = h.scheduler.start_batch(h.spec(vec![item])).unwrap();
    h.wait_finished(&job_id, Duration::from_secs(30));

    let csv = h.scheduler.report(&job_id, ReportFormat::Csv).unwrap();
    assert!(csv.starts_with("item_id,"), "{csv}");
    // The name survives as text, guarded where it begins a cell.
    assert!(csv.contains("'=cmd+calc"), "{csv}");
    assert!(
        csv.contains("=cmd+calc.out"),
        "the real name is still readable: {csv}"
    );
    // No cell may begin a formula.
    for line in csv.split("\r\n").skip(1).filter(|l| !l.is_empty()) {
        for cell in line.split(',') {
            let cell = cell.trim_matches('"');
            assert!(
                !cell.starts_with('=') && !cell.starts_with('@'),
                "unguarded cell {cell:?} in {line}"
            );
        }
    }

    let json = h.scheduler.report(&job_id, ReportFormat::Json).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["app_version"], "0.1.0-test");
    assert_eq!(v["totals"]["complete"], 1);
    assert!(v["scheduler"].as_str().unwrap().contains("worker"));
}

#[test]
fn a_worker_that_never_handshakes_is_reported_rather_than_hanging_forever() {
    let h = harness(1, 30, &[("FAKE_HELLO", "none")]);
    let t0 = Instant::now();
    let e = h
        .scheduler
        .request_now(do_protocol::Request::Probe)
        .unwrap_err();
    assert_eq!(e.code, do_types::ErrorCode::WorkerCrashed);
    assert!(e.message.contains("did not respond"), "{}", e.message);
    // The handshake timeout is 20 s; the point is that it is bounded.
    assert!(t0.elapsed() < Duration::from_secs(40));
}

#[test]
fn a_protocol_version_mismatch_is_refused_with_a_clear_error() {
    let h = harness(1, 30, &[("FAKE_PROTOCOL", "9999")]);
    let e = h
        .scheduler
        .request_now(do_protocol::Request::Probe)
        .unwrap_err();
    assert_eq!(e.code, do_types::ErrorCode::ProtocolError);
    assert!(e.message.contains("protocol version"), "{}", e.message);
}

#[test]
fn stale_scratch_files_from_a_previous_session_are_swept() {
    let h = harness(1, 30, &[]);
    let stale = h.scratch.join(".do-tmp-leftover");
    std::fs::write(&stale, b"partial artifact").unwrap();
    let keep = h.scratch.join("real-artifact.bin");
    std::fs::write(&keep, b"x").unwrap();
    assert_eq!(h.scheduler.sweep_scratch(&h.scratch), 1);
    assert!(!stale.exists());
    assert!(keep.exists());
}

#[test]
fn an_empty_batch_is_refused() {
    let h = harness(1, 30, &[]);
    let e = h.scheduler.start_batch(h.spec(vec![])).unwrap_err();
    assert_eq!(e.code, do_types::ErrorCode::PreflightRejected);
}
