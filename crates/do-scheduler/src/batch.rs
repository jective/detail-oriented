//! The batch engine.
//!
//! ## Shape
//!
//! [`BatchEngine::start`] validates nothing, encodes nothing and writes nothing: it
//! records the job in the journal, spawns a driver thread and returns the job id. That is
//! the "starting a batch returns a job ID promptly" requirement, and it is asserted by a
//! test that measures how long `start` takes while the fake worker is deliberately slow.
//!
//! ## The driver thread
//!
//! One thread per job owns the item list. It keeps up to `plan.workers` items in flight in
//! the pool's normal lane, and handles each completion itself:
//!
//! 1. the worker hands back a **complete** artifact in the scratch directory;
//! 2. only-keep-smaller is evaluated against the artifact's real byte count;
//! 3. `do_fs::commit` places it (temp → fsync → verify → re-check collision → rename);
//! 4. an [`ItemResult`] is journalled and emitted.
//!
//! Commits happen on the driver thread, one at a time. Encoding is what takes the time, so
//! serialising the final rename costs almost nothing and buys strictly ordered events and
//! journal writes.
//!
//! ## Cancel, pause, retry
//!
//! * **Cancel** empties the pending list immediately (each dropped item is reported as
//!   `Canceled`), asks the pool to cancel the in-flight requests cooperatively, and lets
//!   the pool kill any worker that ignores it. Nothing half-written survives: the commit
//!   step is the only thing that touches user files and it cleans up its temp file.
//! * **Pause** stops *between files*. Items already handed to a worker run to completion,
//!   because no bundled codec can suspend an encode mid-frame. The status snapshot says
//!   `paused` and the UI is expected to say "will stop after the current files".
//! * **Retry failed** starts a *new* job containing only the items whose recorded stage is
//!   `Failed`. Successful items are not touched or re-encoded.

use crate::journal::{JobState, Journal, JournalItem};
use crate::pool::{Priority, WorkerPool};
use do_fs::writer::{CommitOutcome, CommitRequest, FileSinkFactory};
use do_protocol::{Request, Response};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::job::{ItemResult, JobStatus, Progress, ProgressEvent, Stage, Verification};
use do_types::output::CollisionPolicy;
use do_types::project::{ItemReloadStatus, ProjectReloadReport};
use do_types::settings::{
    ChangeCategory, ChangeEntry, ChangeSummary, ExportSettings, ProtectionMasks,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

/// How long the driver waits between polls while paused or while draining.
const DRIVER_POLL: Duration = Duration::from_millis(100);

/// Receives everything the UI needs to follow a job.
///
/// Implementations must be cheap and must not block: they are called from the driver
/// thread and from pool threads. The Tauri implementation just emits an event.
pub trait EventSink: Send + Sync {
    /// A progress update. `seq` is monotonically increasing per job.
    fn progress(&self, event: ProgressEvent);
    /// A terminal per-item result.
    fn item_result(&self, result: ItemResult);
}

/// An event sink that discards everything (used by tests that only check state).
pub struct NullEvents;

impl EventSink for NullEvents {
    fn progress(&self, _event: ProgressEvent) {}
    fn item_result(&self, _result: ItemResult) {}
}

/// One item of a batch, fully resolved: the caller has authorised both paths and run
/// preflight over the destination.
#[derive(Debug, Clone)]
pub struct BatchItem {
    /// Queue item id.
    pub item_id: String,
    /// Canonical source path.
    pub source: PathBuf,
    /// Authorised destination path for the primary output.
    pub dest: PathBuf,
    /// Destinations for the additional outputs of a separate-files export.
    ///
    /// Entry `n` is the destination for **frame index `n + 1`**; the primary [`Self::dest`]
    /// is frame index 0. Selecting by the frame index the worker reports — rather than by
    /// the position the artifact happened to arrive in — means an engine that skips a frame
    /// or returns them out of order still writes each one to the name planned for it.
    ///
    /// Empty for the usual single-output case. An extra artifact whose frame index has no
    /// planned destination fails the item with an explicit error rather than inventing a
    /// file name.
    pub extra_dests: Vec<PathBuf>,
    /// Settings for this item (batch default already merged with any override).
    pub settings: ExportSettings,
    /// Protection masks for this item.
    pub masks: ProtectionMasks,
    /// Source size at queue time.
    pub source_bytes: u64,
    /// Source modification time at queue time (unix ms).
    pub source_mtime_ms: u64,
    /// Source BLAKE3 digest at queue time.
    pub source_digest: String,
    /// Frame/page to export (`None` = follow `settings.multi_image`).
    pub frame: Option<u32>,
    /// Cache key of an exact preview artifact that may be reused, if the app has one.
    pub reuse_cache_key: Option<String>,
}

/// Everything a batch needs beyond its items.
#[derive(Debug, Clone)]
pub struct BatchSpec {
    /// Items.
    pub items: Vec<BatchItem>,
    /// Collision policy for the commit step.
    pub collision: CollisionPolicy,
    /// Preserve each source's modification time on its output.
    pub preserve_mtime: bool,
    /// Serialised batch-default `ExportSettings`, for the journal and the report.
    pub settings_json: String,
    /// Serialised `OutputSettings`, for the journal and the report.
    pub output_json: String,
}

#[derive(Debug, Default)]
struct JobRuntime {
    total: u32,
    complete: u32,
    failed: u32,
    skipped: u32,
    canceled: u32,
    active: Vec<String>,
    results: Vec<ItemResult>,
    finished: bool,
    paused: bool,
}

struct JobShared {
    job_id: String,
    seq: AtomicU64,
    cancel: AtomicBool,
    runtime: Mutex<JobRuntime>,
    cv: Condvar,
    /// Pool request ids currently belonging to this job, so cancel can target them.
    requests: Mutex<Vec<u64>>,
    /// Held across "allocate a seq" + "hand the event to the sink".
    ///
    /// Without it, two threads could allocate seq 4 and 5 and then deliver 5 before 4.
    /// Allocation and delivery under one lock is what makes the ordering promise in
    /// ADR 0003 ("preserve event ordering") true rather than approximately true; the
    /// critical section is a channel send, so contention is irrelevant.
    emit: Mutex<()>,
}

impl JobShared {
    fn last_seq(&self) -> u64 {
        self.seq.load(Ordering::SeqCst)
    }

    /// Allocate the next sequence number and deliver the event in that order.
    fn emit(&self, sink: &dyn EventSink, mut make: impl FnMut(u64) -> ProgressEvent) {
        let _guard = lock(&self.emit);
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        sink.progress(make(seq));
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Configuration the engine needs to do its work.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Session scratch directory (where workers write artifacts).
    pub scratch_dir: PathBuf,
    /// Application version, recorded in reports.
    pub app_version: String,
    /// One-line description of the concurrency plan, recorded in reports.
    pub scheduler_note: String,
    /// Jobs to keep in the journal.
    pub journal_keep: usize,
}

/// The batch engine.
pub struct BatchEngine {
    pool: Arc<WorkerPool>,
    journal: Arc<Mutex<Journal>>,
    events: Arc<dyn EventSink>,
    cfg: EngineConfig,
    jobs: Mutex<HashMap<String, Arc<JobShared>>>,
}

impl BatchEngine {
    /// Build the engine.
    pub fn new(
        pool: Arc<WorkerPool>,
        journal: Arc<Mutex<Journal>>,
        events: Arc<dyn EventSink>,
        cfg: EngineConfig,
    ) -> Arc<BatchEngine> {
        Arc::new(BatchEngine {
            pool,
            journal,
            events,
            cfg,
            jobs: Mutex::new(HashMap::new()),
        })
    }

    /// The journal, for the "recent jobs" list.
    pub fn journal(&self) -> &Arc<Mutex<Journal>> {
        &self.journal
    }

    /// Start a batch. Returns as soon as the job is recorded — never waits for work.
    pub fn start(self: &Arc<Self>, spec: BatchSpec) -> DoResult<String> {
        if spec.items.is_empty() {
            return Err(DoError::new(
                ErrorCode::PreflightRejected,
                "There is nothing to export",
            ));
        }
        let job_id = uuid::Uuid::new_v4().to_string();
        let journal_items: Vec<JournalItem> = spec.items.iter().map(to_journal_item).collect();
        {
            let mut j = lock(&self.journal);
            j.begin_job(
                &job_id,
                &journal_items,
                &spec.settings_json,
                &spec.output_json,
                &self.cfg.scheduler_note,
            )?;
            if let Err(e) = j.prune(self.cfg.journal_keep) {
                tracing::warn!(error = %e, "could not prune the batch history");
            }
        }

        let shared = Arc::new(JobShared {
            job_id: job_id.clone(),
            seq: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            runtime: Mutex::new(JobRuntime {
                total: spec.items.len() as u32,
                ..Default::default()
            }),
            cv: Condvar::new(),
            requests: Mutex::new(Vec::new()),
            emit: Mutex::new(()),
        });
        lock(&self.jobs).insert(job_id.clone(), shared.clone());

        let engine = self.clone();
        let job_id_for_thread = job_id.clone();
        std::thread::Builder::new()
            .name(format!("do-batch-{}", &job_id[..8]))
            .spawn(move || engine.drive(shared, spec))
            .map_err(|e| DoError::internal(format!("cannot start the batch thread: {e}")))?;

        tracing::info!(job_id = %job_id_for_thread, "batch started");
        Ok(job_id)
    }

    /// Live status if the job is still known to this session, otherwise the journalled
    /// snapshot.
    pub fn status(&self, job_id: &str) -> DoResult<JobStatus> {
        if let Some(shared) = lock(&self.jobs).get(job_id).cloned() {
            let r = lock(&shared.runtime);
            return Ok(JobStatus {
                job_id: job_id.to_string(),
                total: r.total,
                complete: r.complete,
                failed: r.failed,
                skipped: r.skipped,
                canceled: r.canceled,
                active: r.active.clone(),
                last_seq: shared.last_seq(),
                paused: r.paused,
                finished: r.finished,
                results: r.results.clone(),
            });
        }
        lock(&self.journal).job_status(job_id)
    }

    /// Cancel a job: drain the queue now, cancel in-flight work cooperatively.
    pub fn cancel(&self, job_id: &str) -> DoResult<()> {
        let shared = self.job(job_id)?;
        shared.cancel.store(true, Ordering::SeqCst);
        {
            let mut r = lock(&shared.runtime);
            r.paused = false;
        }
        shared.cv.notify_all();
        let ids: Vec<u64> = lock(&shared.requests).clone();
        for id in ids {
            self.pool.cancel(id);
        }
        Ok(())
    }

    /// Pause between files.
    pub fn pause(&self, job_id: &str) -> DoResult<()> {
        let shared = self.job(job_id)?;
        lock(&shared.runtime).paused = true;
        shared.cv.notify_all();
        Ok(())
    }

    /// Resume a paused job.
    pub fn resume_paused(&self, job_id: &str) -> DoResult<()> {
        let shared = self.job(job_id)?;
        lock(&shared.runtime).paused = false;
        shared.cv.notify_all();
        Ok(())
    }

    /// Start a new job containing only the items that failed in `job_id`.
    ///
    /// Successful items are neither re-encoded nor re-written.
    pub fn retry_failed(self: &Arc<Self>, job_id: &str) -> DoResult<String> {
        let status = self.status(job_id)?;
        let failed: Vec<String> = status
            .results
            .iter()
            .filter(|r| r.stage == Stage::Failed)
            .map(|r| r.item_id.clone())
            .collect();
        if failed.is_empty() {
            return Err(DoError::new(
                ErrorCode::PreflightRejected,
                "No items in that batch failed",
            ));
        }
        let (journal_items, settings_json, output_json) = {
            let j = lock(&self.journal);
            let (s, o) = j.job_settings(job_id)?.ok_or_else(|| {
                DoError::new(
                    ErrorCode::InvalidPersistedData,
                    "That batch is not in the history",
                )
            })?;
            let items: Vec<JournalItem> = j
                .items(job_id)?
                .into_iter()
                .filter(|i| failed.contains(&i.item_id))
                .collect();
            (items, s, o)
        };
        let items = rebuild_items(&journal_items)?;
        self.start(BatchSpec {
            items,
            collision: parse_collision(&output_json),
            preserve_mtime: parse_preserve_mtime(&output_json),
            settings_json,
            output_json,
        })
    }

    /// Resume a journalled job after revalidating every remaining source.
    ///
    /// Items whose size, modification time or digest no longer match what was recorded are
    /// **not** re-run: they come back in the report as `Changed` (or `Missing`) so the user
    /// decides. Everything else is started as a new job.
    pub fn resume_from_journal(
        self: &Arc<Self>,
        job_id: &str,
    ) -> DoResult<(String, ProjectReloadReport)> {
        let (remaining, settings_json, output_json) = {
            let j = lock(&self.journal);
            let (s, o) = j.job_settings(job_id)?.ok_or_else(|| {
                DoError::new(
                    ErrorCode::InvalidPersistedData,
                    "That batch is not in the history",
                )
            })?;
            (j.resumable_items(job_id)?, s, o)
        };
        if remaining.is_empty() {
            return Err(DoError::new(
                ErrorCode::PreflightRejected,
                "Every item in that batch already has a result",
            ));
        }

        let mut report = ProjectReloadReport {
            items: Vec::new(),
            warnings: Vec::new(),
        };
        let mut usable = Vec::new();
        for it in &remaining {
            match revalidate(it) {
                ItemReloadStatus::Unchanged => {
                    report
                        .items
                        .push((it.item_id.clone(), ItemReloadStatus::Unchanged));
                    usable.push(it.clone());
                }
                other => report.items.push((it.item_id.clone(), other)),
            }
        }
        let changed = report
            .items
            .iter()
            .filter(|(_, s)| *s == ItemReloadStatus::Changed)
            .count();
        let missing = report
            .items
            .iter()
            .filter(|(_, s)| *s == ItemReloadStatus::Missing)
            .count();
        if changed > 0 {
            report.warnings.push(format!(
                "{changed} source file(s) changed since the batch was recorded and were left out."
            ));
        }
        if missing > 0 {
            report
                .warnings
                .push(format!("{missing} source file(s) are missing."));
        }
        if usable.is_empty() {
            return Err(DoError::new(
                ErrorCode::SourceChanged,
                "None of the remaining source files are unchanged, so nothing can be resumed",
            )
            .with_detail(report.warnings.join(" ")));
        }

        let items = rebuild_items(&usable)?;
        let new_id = self.start(BatchSpec {
            items,
            collision: parse_collision(&output_json),
            preserve_mtime: parse_preserve_mtime(&output_json),
            settings_json,
            output_json,
        })?;
        Ok((new_id, report))
    }

    /// Render a report for a job.
    pub fn report(&self, job_id: &str, format: do_types::queue::ReportFormat) -> DoResult<String> {
        let status = self.status(job_id)?;
        crate::report::render(
            &status,
            format,
            &self.cfg.app_version,
            &self.cfg.scheduler_note,
        )
    }

    /// Job ids known to the journal, newest first.
    pub fn job_ids(&self) -> DoResult<Vec<String>> {
        lock(&self.journal).job_ids()
    }

    fn job(&self, job_id: &str) -> DoResult<Arc<JobShared>> {
        lock(&self.jobs).get(job_id).cloned().ok_or_else(|| {
            DoError::new(
                ErrorCode::InvalidPersistedData,
                "That batch is not running in this session",
            )
            .with_detail(format!("unknown job_id {job_id}"))
        })
    }

    fn emit_progress(
        &self,
        shared: &JobShared,
        item_id: Option<&str>,
        stage: Stage,
        progress: Progress,
        message: Option<String>,
        error: Option<DoError>,
    ) {
        shared.emit(self.events.as_ref(), |seq| ProgressEvent {
            job_id: shared.job_id.clone(),
            item_id: item_id.map(|s| s.to_string()),
            seq,
            stage,
            progress,
            message: message.clone(),
            error: error.clone(),
            timestamp_ms: now_ms(),
        });
    }

    // ---------------------------------------------------------------------------------
    // driver
    // ---------------------------------------------------------------------------------

    fn drive(self: Arc<Self>, shared: Arc<JobShared>, spec: BatchSpec) {
        let window = self.pool.plan().workers.max(1);
        let (tx, rx) = mpsc::channel::<Completion>();
        let items = spec.items.clone();
        let mut next = 0usize;
        let mut inflight = 0usize;
        let started = Instant::now();

        self.emit_progress(
            &shared,
            None,
            Stage::Queued,
            Progress::Fraction { value: 0.0 },
            Some(format!("{} item(s) queued", items.len())),
            None,
        );

        loop {
            let cancelled = shared.cancel.load(Ordering::SeqCst);
            let paused = lock(&shared.runtime).paused;

            // ---- cancellation drains everything that has not started -----------------
            if cancelled && next < items.len() {
                for item in &items[next..] {
                    let result = terminal_result(item, Stage::Canceled, None, None, 0);
                    self.finish_item(&shared, result);
                }
                next = items.len();
            }

            // ---- submit --------------------------------------------------------------
            if !cancelled && !paused {
                while inflight < window && next < items.len() {
                    self.submit_item(&shared, &items[next], &spec, tx.clone());
                    next += 1;
                    inflight += 1;
                }
            }

            if inflight == 0 && (next >= items.len()) {
                break;
            }

            // ---- wait ----------------------------------------------------------------
            match rx.recv_timeout(DRIVER_POLL) {
                Ok(completion) => {
                    inflight -= 1;
                    self.handle_completion(&shared, &items, &spec, completion);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        // ---- finish -------------------------------------------------------------------
        let cancelled = shared.cancel.load(Ordering::SeqCst);
        {
            let mut r = lock(&shared.runtime);
            r.finished = true;
            r.active.clear();
            r.paused = false;
        }
        let state = if cancelled {
            JobState::Canceled
        } else {
            JobState::Finished
        };
        if let Err(e) = lock(&self.journal).finish_job(&shared.job_id, state) {
            tracing::warn!(error = %e, "could not record the end of the batch");
        }
        self.emit_progress(
            &shared,
            None,
            if cancelled {
                Stage::Canceled
            } else {
                Stage::Complete
            },
            Progress::Fraction { value: 1.0 },
            Some(format!(
                "finished in {} ms",
                started.elapsed().as_millis() as u64
            )),
            None,
        );
        shared.cv.notify_all();
        tracing::info!(
            job_id = %shared.job_id,
            elapsed_ms = started.elapsed().as_millis() as u64,
            cancelled,
            "batch finished"
        );
    }

    fn submit_item(
        &self,
        shared: &Arc<JobShared>,
        item: &BatchItem,
        spec: &BatchSpec,
        tx: mpsc::Sender<Completion>,
    ) {
        let _ = spec;
        lock(&shared.runtime).active.push(item.item_id.clone());
        self.emit_progress(
            shared,
            Some(&item.item_id),
            Stage::Queued,
            Progress::Fraction { value: 0.0 },
            None,
            None,
        );

        let request = Request::Export {
            path: item.source.to_string_lossy().into_owned(),
            settings: item.settings.clone(),
            masks: item.masks.clone(),
            frame: item.frame,
            reuse_cache_key: item.reuse_cache_key.clone(),
        };

        let request_id = self.pool.next_request_id();
        lock(&shared.requests).push(request_id);

        // Progress frames from the worker become per-item ProgressEvents.
        let events = self.events.clone();
        let shared_for_progress = shared.clone();
        let item_id = item.item_id.clone();
        let progress = Arc::new(move |stage, p, message: Option<String>| {
            shared_for_progress.emit(events.as_ref(), |seq| ProgressEvent {
                job_id: shared_for_progress.job_id.clone(),
                item_id: Some(item_id.clone()),
                seq,
                stage,
                progress: p,
                message: message.clone(),
                error: None,
                timestamp_ms: now_ms(),
            });
        });

        let started = Instant::now();
        let item_id = item.item_id.clone();
        self.pool.submit_id(
            request_id,
            Priority::Normal,
            request,
            Some(progress),
            Box::new(move |outcome| {
                let _ = tx.send(Completion {
                    item_id,
                    request_id,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    outcome,
                });
            }),
        );
    }

    fn handle_completion(
        &self,
        shared: &Arc<JobShared>,
        items: &[BatchItem],
        spec: &BatchSpec,
        completion: Completion,
    ) {
        lock(&shared.requests).retain(|id| *id != completion.request_id);
        let Some(item) = items.iter().find(|i| i.item_id == completion.item_id) else {
            tracing::error!(item_id = %completion.item_id, "completion for an unknown item");
            return;
        };

        let result = match completion.outcome {
            Err(e) if e.code == ErrorCode::Canceled => {
                terminal_result(item, Stage::Canceled, None, None, completion.elapsed_ms)
            }
            Err(e) => terminal_result(item, Stage::Failed, Some(e), None, completion.elapsed_ms),
            Ok(Response::Exported {
                artifact,
                verification,
                changes,
                engines,
                extra,
                metadata_changes,
                sidecar,
                ..
            }) => {
                let _ = sidecar;
                self.place_export(
                    shared,
                    item,
                    spec,
                    artifact,
                    verification,
                    changes,
                    engines,
                    extra,
                    metadata_changes,
                    completion.elapsed_ms,
                )
            }
            Ok(other) => terminal_result(
                item,
                Stage::Failed,
                Some(
                    DoError::new(
                        ErrorCode::ProtocolError,
                        "The image worker answered an export with the wrong kind of response",
                    )
                    .with_detail(format!("{other:?}")),
                ),
                None,
                completion.elapsed_ms,
            ),
        };
        self.finish_item(shared, result);
    }

    #[allow(clippy::too_many_arguments)]
    fn place_export(
        &self,
        shared: &Arc<JobShared>,
        item: &BatchItem,
        spec: &BatchSpec,
        artifact: do_protocol::ArtifactRef,
        verification: Verification,
        mut changes: ChangeSummary,
        engines: Vec<(do_types::EngineId, String)>,
        extra: Vec<(u32, do_protocol::ArtifactRef)>,
        metadata_changes: Vec<do_types::metadata::MetadataChange>,
        elapsed_ms: u64,
    ) -> ItemResult {
        let artifact_path = self.cfg.scratch_dir.join(&artifact.rel_path);

        // ---- only keep smaller --------------------------------------------------------
        //
        // The comparison is against the *complete* artifact the encoder produced, and the
        // alternative to writing it is writing nothing at all. We never copy the source
        // bytes under the new extension: that would produce a file whose contents do not
        // match its name, which is worse than skipping.
        if item.settings.only_keep_smaller && artifact.bytes >= item.source_bytes {
            let _ = std::fs::remove_file(&artifact_path);
            let mut r = terminal_result(item, Stage::Skipped, None, None, elapsed_ms);
            r.skipped_not_smaller = true;
            r.output_bytes = Some(artifact.bytes);
            r.savings = Some(savings(item.source_bytes, artifact.bytes));
            r.output_format = item.settings.encode.format();
            r.engines = engines;
            r.changes = changes;
            r.verification = Verification::NotVerified {
                reason: format!(
                    "not written: the {} output was {} bytes, the source is {} bytes",
                    item.settings.encode.format().display_name(),
                    artifact.bytes,
                    item.source_bytes
                ),
            };
            self.emit_progress(
                shared,
                Some(&item.item_id),
                Stage::Skipped,
                Progress::Fraction { value: 1.0 },
                Some("kept the original: the new file was not smaller".into()),
                None,
            );
            return r;
        }

        // ---- commit -------------------------------------------------------------------
        self.emit_progress(
            shared,
            Some(&item.item_id),
            Stage::Writing,
            Progress::Indeterminate,
            None,
            None,
        );

        let preserve = if spec.preserve_mtime {
            std::fs::metadata(&item.source)
                .and_then(|m| m.modified())
                .ok()
        } else {
            None
        };
        let mut request = CommitRequest::new(
            &artifact_path,
            &item.dest,
            &item.source,
            spec.collision,
            artifact.bytes,
            &artifact.digest,
        );
        request.preserve_mtime = preserve;

        let cancelled = || shared.cancel.load(Ordering::SeqCst);
        let outcome = do_fs::writer::commit(&request, &FileSinkFactory, &cancelled);

        // ---- extra outputs (separate-files export) -----------------------------------
        let mut extra_written = Vec::new();
        let mut extra_error = None;
        if !extra.is_empty() {
            // Frame index 0 is the primary output, so frame `n` is `extra_dests[n - 1]`.
            let planned_for = |frame: u32| -> Option<&PathBuf> {
                let slot = (frame as usize).checked_sub(1)?;
                item.extra_dests.get(slot)
            };
            let unplanned: Vec<u32> = extra
                .iter()
                .map(|(frame, _)| *frame)
                .filter(|f| planned_for(*f).is_none())
                .collect();
            if !unplanned.is_empty() {
                extra_error = Some(
                    DoError::new(
                        ErrorCode::PreflightRejected,
                        "This image produced more output files than the naming template \
                         planned for",
                    )
                    .with_detail(format!(
                        "{} extra artifacts, {} planned destinations; frame(s) \
                         {unplanned:?} have no planned name. Add {{index}} to the naming \
                         template.",
                        extra.len(),
                        item.extra_dests.len()
                    )),
                );
            } else {
                for (frame, art) in extra.iter() {
                    let path = self.cfg.scratch_dir.join(&art.rel_path);
                    let Some(dest) = planned_for(*frame) else {
                        continue; // unreachable: every frame was checked above
                    };
                    let mut req = CommitRequest::new(
                        &path,
                        dest,
                        &item.source,
                        spec.collision,
                        art.bytes,
                        &art.digest,
                    );
                    req.preserve_mtime = preserve;
                    match do_fs::writer::commit(&req, &FileSinkFactory, &cancelled) {
                        Ok(CommitOutcome::Written { dest, .. }) => extra_written.push(dest),
                        Ok(CommitOutcome::Skipped { dest, reason }) => {
                            tracing::info!(
                                path = %dest.display(),
                                reason = reason.code(),
                                "extra output skipped"
                            );
                        }
                        Err(e) => {
                            extra_error = Some(e);
                            break;
                        }
                    }
                }
            }
        }
        if !extra_written.is_empty() {
            changes.entries.push(ChangeEntry {
                category: ChangeCategory::Frames,
                summary: format!(
                    "{} additional file(s) written: {}",
                    extra_written.len(),
                    extra_written
                        .iter()
                        .map(|p| do_fs::display_path(p))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                lossy: false,
            });
        }

        match outcome {
            Ok(CommitOutcome::Written {
                dest,
                bytes,
                backup,
                replaced,
                mtime_not_applied,
            }) => {
                if let Some(b) = &backup {
                    changes.entries.push(ChangeEntry {
                        category: ChangeCategory::Metadata,
                        summary: format!("existing file backed up as {}", do_fs::display_path(b)),
                        lossy: false,
                    });
                }
                if mtime_not_applied {
                    changes.contract_notes.push(
                        "the source modification time could not be applied to the output"
                            .to_string(),
                    );
                }
                if let Some(e) = extra_error {
                    let mut r = terminal_result(
                        item,
                        Stage::Failed,
                        Some(e),
                        Some(do_fs::display_path(&dest)),
                        elapsed_ms,
                    );
                    r.output_bytes = Some(bytes);
                    r.engines = engines;
                    r.changes = changes;
                    r.verification = verification;
                    // The main output *was* written, so its metadata report is real.
                    r.metadata_changes = metadata_changes;
                    return r;
                }
                self.emit_progress(
                    shared,
                    Some(&item.item_id),
                    Stage::Complete,
                    Progress::Fraction { value: 1.0 },
                    Some(if replaced {
                        "replaced the existing file".into()
                    } else {
                        "written".to_string()
                    }),
                    None,
                );
                let mut r = terminal_result(
                    item,
                    Stage::Complete,
                    None,
                    Some(do_fs::display_path(&dest)),
                    elapsed_ms,
                );
                r.output_bytes = Some(bytes);
                r.savings = Some(savings(item.source_bytes, bytes));
                r.output_format = item.settings.encode.format();
                r.engines = engines;
                r.contract = changes.effective_contract;
                r.verification = verification;
                r.changes = changes;
                r.metadata_changes = metadata_changes;
                r
            }
            Ok(CommitOutcome::Skipped { dest, reason }) => {
                self.emit_progress(
                    shared,
                    Some(&item.item_id),
                    Stage::Skipped,
                    Progress::Fraction { value: 1.0 },
                    Some("a file with that name appeared before this one was written".into()),
                    None,
                );
                let mut r = terminal_result(
                    item,
                    Stage::Skipped,
                    None,
                    Some(do_fs::display_path(&dest)),
                    elapsed_ms,
                );
                r.output_bytes = Some(artifact.bytes);
                r.output_format = item.settings.encode.format();
                r.engines = engines;
                r.changes = changes;
                r.verification = Verification::NotVerified {
                    reason: format!("not written ({})", reason.code()),
                };
                r
            }
            Err(e) => {
                let stage = if e.code == ErrorCode::Canceled {
                    Stage::Canceled
                } else {
                    Stage::Failed
                };
                self.emit_progress(
                    shared,
                    Some(&item.item_id),
                    stage,
                    Progress::Fraction { value: 1.0 },
                    None,
                    Some(e.clone()),
                );
                let mut r = terminal_result(item, stage, Some(e), None, elapsed_ms);
                r.engines = engines;
                r.changes = changes;
                r
            }
        }
    }

    fn finish_item(&self, shared: &Arc<JobShared>, result: ItemResult) {
        {
            let mut r = lock(&shared.runtime);
            r.active.retain(|id| *id != result.item_id);
            match result.stage {
                Stage::Complete => r.complete += 1,
                Stage::Failed => r.failed += 1,
                Stage::Skipped => r.skipped += 1,
                Stage::Canceled => r.canceled += 1,
                _ => {}
            }
            r.results.push(result.clone());
        }
        if let Err(e) = lock(&self.journal).record_result(&shared.job_id, &result) {
            tracing::warn!(error = %e, "could not journal an item result");
        }
        self.events.item_result(result);
        shared.cv.notify_all();
    }
}

struct Completion {
    item_id: String,
    request_id: u64,
    elapsed_ms: u64,
    outcome: DoResult<Response>,
}

fn savings(source_bytes: u64, output_bytes: u64) -> f64 {
    if source_bytes == 0 {
        0.0
    } else {
        1.0 - (output_bytes as f64 / source_bytes as f64)
    }
}

fn terminal_result(
    item: &BatchItem,
    stage: Stage,
    error: Option<DoError>,
    output_path: Option<String>,
    elapsed_ms: u64,
) -> ItemResult {
    ItemResult {
        item_id: item.item_id.clone(),
        stage,
        source_path: do_fs::display_path(&item.source),
        output_path,
        source_bytes: item.source_bytes,
        output_bytes: None,
        savings: None,
        output_format: item.settings.encode.format(),
        engines: Vec::new(),
        contract: item.settings.contract,
        verification: Verification::NotVerified {
            reason: match stage {
                Stage::Canceled => "cancelled before the output was verified".to_string(),
                Stage::Failed => "the export did not finish".to_string(),
                Stage::Skipped => "nothing was written".to_string(),
                _ => "not verified".to_string(),
            },
        },
        changes: ChangeSummary {
            effective_contract: item.settings.contract,
            ..ChangeSummary::default()
        },
        error,
        elapsed_ms,
        skipped_not_smaller: false,
        // Filled in by `place_export` only when an output was actually written; an item
        // that wrote nothing has no metadata report to give.
        metadata_changes: Vec::new(),
    }
}

fn to_journal_item(item: &BatchItem) -> JournalItem {
    JournalItem {
        item_id: item.item_id.clone(),
        source_path: item.source.clone(),
        dest_path: item.dest.clone(),
        extra_dests: item.extra_dests.clone(),
        source_bytes: item.source_bytes,
        source_mtime_ms: item.source_mtime_ms,
        source_digest: item.source_digest.clone(),
        settings_json: serde_json::to_string(&item.settings).unwrap_or_else(|_| "null".into()),
        masks_json: serde_json::to_string(&item.masks).unwrap_or_else(|_| "null".into()),
    }
}

fn rebuild_items(journal_items: &[JournalItem]) -> DoResult<Vec<BatchItem>> {
    let mut out = Vec::with_capacity(journal_items.len());
    for it in journal_items {
        let settings: ExportSettings = serde_json::from_str(&it.settings_json).map_err(|e| {
            DoError::new(
                ErrorCode::InvalidPersistedData,
                "The recorded settings for one of those items could not be read",
            )
            .with_detail(format!("item {}: {e}", it.item_id))
        })?;
        let masks: ProtectionMasks = serde_json::from_str(&it.masks_json).unwrap_or_default();
        out.push(BatchItem {
            item_id: it.item_id.clone(),
            source: it.source_path.clone(),
            dest: it.dest_path.clone(),
            extra_dests: it.extra_dests.clone(),
            settings,
            masks,
            source_bytes: it.source_bytes,
            source_mtime_ms: it.source_mtime_ms,
            source_digest: it.source_digest.clone(),
            frame: None,
            reuse_cache_key: None,
        });
    }
    Ok(out)
}

/// Re-check one journalled source against the file system.
pub fn revalidate(item: &JournalItem) -> ItemReloadStatus {
    let Ok(md) = std::fs::metadata(&item.source_path) else {
        return ItemReloadStatus::Missing;
    };
    let mtime_ms = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64);
    if md.len() != item.source_bytes || mtime_ms != Some(item.source_mtime_ms) {
        return ItemReloadStatus::Changed;
    }
    match do_fs::writer::hash_file(&item.source_path) {
        Ok(d) if d == item.source_digest => ItemReloadStatus::Unchanged,
        Ok(_) => ItemReloadStatus::Changed,
        Err(_) => ItemReloadStatus::Missing,
    }
}

fn parse_collision(output_json: &str) -> CollisionPolicy {
    serde_json::from_str::<do_types::output::OutputSettings>(output_json)
        .map(|o| o.collision)
        .unwrap_or_default()
}

fn parse_preserve_mtime(output_json: &str) -> bool {
    serde_json::from_str::<do_types::output::OutputSettings>(output_json)
        .map(|o| o.preserve_mtime)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn savings_can_be_negative() {
        assert!((savings(1000, 400) - 0.6).abs() < 1e-9);
        assert!(savings(1000, 2000) < 0.0);
        assert_eq!(savings(0, 100), 0.0);
    }

    #[test]
    fn collision_and_mtime_are_read_back_from_the_journalled_output_settings() {
        let o = do_types::output::OutputSettings {
            collision: CollisionPolicy::Backup,
            preserve_mtime: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&o).unwrap();
        assert_eq!(parse_collision(&json), CollisionPolicy::Backup);
        assert!(parse_preserve_mtime(&json));
        // Garbage falls back to the safe defaults rather than panicking.
        assert_eq!(parse_collision("not json"), CollisionPolicy::Skip);
        assert!(!parse_preserve_mtime("not json"));
    }

    #[test]
    fn revalidation_notices_size_and_content_changes() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("a.png");
        std::fs::write(&src, b"aaaa").unwrap();
        let md = std::fs::metadata(&src).unwrap();
        let mut item = JournalItem {
            item_id: "i".into(),
            source_path: src.clone(),
            dest_path: d.path().join("out.jpg"),
            extra_dests: vec![],
            source_bytes: md.len(),
            source_mtime_ms: md
                .modified()
                .unwrap()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            source_digest: do_fs::writer::hash_file(&src).unwrap(),
            settings_json: "{}".into(),
            masks_json: "{}".into(),
        };
        assert_eq!(revalidate(&item), ItemReloadStatus::Unchanged);

        item.source_bytes += 1;
        assert_eq!(revalidate(&item), ItemReloadStatus::Changed);
        item.source_bytes = md.len();

        item.source_digest = "0".repeat(64);
        assert_eq!(revalidate(&item), ItemReloadStatus::Changed);

        std::fs::remove_file(&src).unwrap();
        assert_eq!(revalidate(&item), ItemReloadStatus::Missing);
    }

    #[test]
    fn rebuilding_items_reports_unreadable_settings_instead_of_guessing() {
        let it = JournalItem {
            item_id: "i".into(),
            source_path: PathBuf::from("/a"),
            dest_path: PathBuf::from("/b"),
            extra_dests: vec![],
            source_bytes: 1,
            source_mtime_ms: 1,
            source_digest: "d".into(),
            settings_json: "{ broken".into(),
            masks_json: "{}".into(),
        };
        let e = rebuild_items(&[it]).unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidPersistedData);
    }

    #[test]
    fn rebuilding_items_round_trips_real_settings() {
        let settings = ExportSettings::default();
        let it = JournalItem {
            item_id: "i".into(),
            source_path: PathBuf::from("/a"),
            dest_path: PathBuf::from("/b"),
            extra_dests: vec![PathBuf::from("/b-1")],
            source_bytes: 1,
            source_mtime_ms: 1,
            source_digest: "d".into(),
            settings_json: serde_json::to_string(&settings).unwrap(),
            masks_json: serde_json::to_string(&ProtectionMasks::default()).unwrap(),
        };
        let items = rebuild_items(&[it]).unwrap();
        assert_eq!(items[0].settings, settings);
        assert_eq!(items[0].extra_dests, vec![PathBuf::from("/b-1")]);
    }

    #[test]
    fn terminal_results_never_claim_verification_they_did_not_do() {
        let item = BatchItem {
            item_id: "i".into(),
            source: PathBuf::from("/a.png"),
            dest: PathBuf::from("/b.jpg"),
            extra_dests: vec![],
            settings: ExportSettings::default(),
            masks: ProtectionMasks::default(),
            source_bytes: 10,
            source_mtime_ms: 0,
            source_digest: "d".into(),
            frame: None,
            reuse_cache_key: None,
        };
        for stage in [Stage::Canceled, Stage::Failed, Stage::Skipped] {
            let r = terminal_result(&item, stage, None, None, 0);
            assert!(matches!(r.verification, Verification::NotVerified { .. }));
            assert_eq!(r.output_bytes, None);
            assert_eq!(r.savings, None);
            assert!(!r.skipped_not_smaller);
        }
    }
}
