//! Adaptive scheduler, worker pool, batch engine, journal and reports.
//!
//! The app talks to one object, [`Scheduler`]. It owns:
//!
//! * a [`concurrency::ConcurrencyPlan`] sized to the machine (CPU **and** memory),
//! * a [`pool::WorkerPool`] of `do-worker` processes with two priority lanes,
//! * a [`journal::Journal`] (SQLite) recording every job, item and result,
//! * a [`batch::BatchEngine`] that turns a list of items into files on disk through
//!   `do-fs`.
//!
//! Design decisions and their reasons are in `docs/adr/0004-scheduler-policy.md`; the
//! file-safety half is in `docs/adr/0005-file-safety-procedure.md`.
//!
//! ```text
//! app ──submit──▶ WorkerPool ──stdin/stdout frames──▶ do-worker ──▶ codecs
//!  │                  │                                   │
//!  │              two lanes                          artifact in scratch/
//!  │           (previews, exports)                        │
//!  └──start_batch──▶ BatchEngine ──do_fs::commit──▶ the user's file
//!                        │
//!                     Journal (SQLite)
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod batch;
pub mod concurrency;
pub mod journal;
pub mod pool;
pub mod report;
pub mod worker;

pub use batch::{BatchEngine, BatchItem, BatchSpec, EngineConfig, EventSink, NullEvents};
pub use concurrency::{plan_for, plan_from_machine, ConcurrencyPlan};
pub use journal::{JobState, Journal, JournalItem};
pub use pool::{PoolStats, Priority, WorkerPool};
pub use worker::{find_worker_exe, WorkerSpec};

use do_protocol::{Request, Response};
use do_types::capability::ResourceLimits;
use do_types::error::{DoError, DoResult};
use do_types::job::JobStatus;
use do_types::project::ProjectReloadReport;
use do_types::queue::ReportFormat;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// How many finished jobs the journal keeps. Bounded local history, per the brief.
pub const DEFAULT_JOURNAL_KEEP: usize = 50;

/// Everything the scheduler needs from the app.
#[derive(Debug, Clone)]
pub struct SchedulerConfig {
    /// Exact path of the `do-worker` executable.
    pub worker_exe: PathBuf,
    /// Per-session scratch directory (owned by the app; workers only write inside it).
    pub scratch_dir: PathBuf,
    /// Directory holding the bundled native libraries and helper executables.
    pub native_dir: PathBuf,
    /// Path of the journal database. `None` uses an in-memory journal, which means the
    /// session has no resume — the app tells the user so rather than pretending.
    pub journal_path: Option<PathBuf>,
    /// Resource limits in force (the per-request timeout comes from here).
    pub limits: ResourceLimits,
    /// Force a codec-thread count instead of the balanced default.
    pub codec_threads: Option<usize>,
    /// Application version, recorded in reports.
    pub app_version: String,
    /// Jobs to keep in the journal.
    pub journal_keep: usize,
    /// Extra environment variables handed to every worker process.
    ///
    /// This is the only supported way to configure a child: the app never calls
    /// `std::env::set_var`, which is process-global and unsound to race against spawns.
    pub worker_env: Vec<(String, String)>,
}

impl SchedulerConfig {
    /// A configuration with the defaults filled in.
    pub fn new(worker_exe: PathBuf, scratch_dir: PathBuf, native_dir: PathBuf) -> Self {
        Self {
            worker_exe,
            scratch_dir,
            native_dir,
            journal_path: None,
            limits: ResourceLimits::default(),
            codec_threads: None,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            journal_keep: DEFAULT_JOURNAL_KEEP,
            worker_env: Vec::new(),
        }
    }
}

/// The single object the app holds.
pub struct Scheduler {
    pool: Arc<WorkerPool>,
    engine: Arc<BatchEngine>,
    plan: ConcurrencyPlan,
    journal_is_memory_only: bool,
}

impl Scheduler {
    /// Build the scheduler: plan the concurrency, start the pool, open the journal.
    ///
    /// Worker processes are spawned lazily on first use, so this is fast and cannot fail
    /// because of a codec problem.
    pub fn start(cfg: SchedulerConfig, events: Arc<dyn EventSink>) -> DoResult<Scheduler> {
        let plan = concurrency::plan_from_machine(&cfg.limits, cfg.codec_threads);
        Self::start_with_plan(cfg, events, plan)
    }

    /// Build the scheduler with an explicit plan (tests, and a future preference).
    pub fn start_with_plan(
        cfg: SchedulerConfig,
        events: Arc<dyn EventSink>,
        plan: ConcurrencyPlan,
    ) -> DoResult<Scheduler> {
        std::fs::create_dir_all(&cfg.scratch_dir)?;
        let spec = WorkerSpec::new(
            cfg.worker_exe.clone(),
            cfg.scratch_dir.clone(),
            cfg.native_dir.clone(),
            &plan,
            cfg.limits.max_worker_seconds,
        )
        .with_env(cfg.worker_env.clone());
        let pool = Arc::new(WorkerPool::start(spec, plan));

        let (journal, journal_is_memory_only) = match &cfg.journal_path {
            Some(p) => match Journal::open(p) {
                Ok(j) => (j, false),
                Err(e) => {
                    tracing::error!(
                        path = %p.display(),
                        error = %e,
                        "the batch history could not be opened; this session cannot resume batches"
                    );
                    (Journal::open_in_memory()?, true)
                }
            },
            None => (Journal::open_in_memory()?, true),
        };

        let engine = BatchEngine::new(
            pool.clone(),
            Arc::new(Mutex::new(journal)),
            events,
            EngineConfig {
                scratch_dir: cfg.scratch_dir.clone(),
                app_version: cfg.app_version.clone(),
                scheduler_note: plan.describe(),
                journal_keep: cfg.journal_keep,
            },
        );

        tracing::info!(plan = %plan.describe(), journal_is_memory_only, "scheduler started");
        Ok(Scheduler {
            pool,
            engine,
            plan,
            journal_is_memory_only,
        })
    }

    /// The concurrency plan in force.
    pub fn plan(&self) -> &ConcurrencyPlan {
        &self.plan
    }

    /// True when the journal is in memory only, so batches cannot be resumed after a
    /// restart. The UI surfaces this rather than offering a resume that will not work.
    pub fn journal_is_memory_only(&self) -> bool {
        self.journal_is_memory_only
    }

    /// The worker pool, for one-shot requests (previews, thumbnails, inspection, probe).
    pub fn pool(&self) -> &Arc<WorkerPool> {
        &self.pool
    }

    /// The batch engine.
    pub fn engine(&self) -> &Arc<BatchEngine> {
        &self.engine
    }

    /// Run one request in the high-priority lane and wait for it.
    pub fn request_now(&self, request: Request) -> DoResult<Response> {
        self.pool.submit_blocking(Priority::High, request, None)
    }

    /// Allocate a monotonically increasing request id.
    pub fn next_request_id(&self) -> u64 {
        self.pool.next_request_id()
    }

    /// Cancel a one-shot request by id.
    pub fn cancel_request(&self, request_id: u64) {
        self.pool.cancel(request_id);
    }

    /// Start a batch; returns the job id immediately.
    pub fn start_batch(&self, spec: BatchSpec) -> DoResult<String> {
        self.engine.start(spec)
    }

    /// Status snapshot (live if the job belongs to this session, journalled otherwise).
    pub fn batch_status(&self, job_id: &str) -> DoResult<JobStatus> {
        self.engine.status(job_id)
    }

    /// Cancel a batch.
    pub fn cancel_batch(&self, job_id: &str) -> DoResult<()> {
        self.engine.cancel(job_id)
    }

    /// Pause a batch between files.
    pub fn pause_batch(&self, job_id: &str) -> DoResult<()> {
        self.engine.pause(job_id)
    }

    /// Resume a paused batch.
    pub fn resume_batch(&self, job_id: &str) -> DoResult<()> {
        self.engine.resume_paused(job_id)
    }

    /// Start a new batch with only the failed items of `job_id`.
    pub fn retry_failed(&self, job_id: &str) -> DoResult<String> {
        self.engine.retry_failed(job_id)
    }

    /// Render a report for a job.
    pub fn report(&self, job_id: &str, format: ReportFormat) -> DoResult<String> {
        self.engine.report(job_id, format)
    }

    /// Journalled jobs, newest first.
    pub fn journal_list(&self) -> DoResult<Vec<JobStatus>> {
        let ids = self.engine.job_ids()?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            match self.engine.status(&id) {
                Ok(s) => out.push(s),
                Err(e) => tracing::warn!(job_id = %id, error = %e, "skipping a journal entry"),
            }
        }
        Ok(out)
    }

    /// Resume a journalled job after revalidating its remaining sources.
    pub fn resume_from_journal(&self, job_id: &str) -> DoResult<(String, ProjectReloadReport)> {
        self.engine.resume_from_journal(job_id)
    }

    /// Pool counters.
    pub fn pool_stats(&self) -> PoolStats {
        self.pool.stats()
    }

    /// Remove leftover `.do-tmp-*` files from the scratch directory. Called at startup:
    /// a previous session that was killed may have left partial artifacts behind.
    pub fn sweep_scratch(&self, scratch_dir: &std::path::Path) -> usize {
        let stale = do_fs::writer::stale_temp_files(scratch_dir);
        let mut removed = 0;
        for p in stale {
            if std::fs::remove_file(&p).is_ok() {
                removed += 1;
            }
        }
        removed
    }
}

impl std::fmt::Debug for Scheduler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scheduler")
            .field("plan", &self.plan)
            .field("journal_is_memory_only", &self.journal_is_memory_only)
            .finish()
    }
}

/// Convert a `DoError` into an `anyhow`-free boxed error for Tauri's `setup`.
pub fn boxed(e: DoError) -> Box<dyn std::error::Error> {
    Box::new(e)
}
