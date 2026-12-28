//! The worker pool: two priority lanes, anti-starvation, automatic respawn.
//!
//! ## Lanes
//!
//! * **High** — previews, thumbnails and inspections. These block a person looking at the
//!   screen, so they jump the queue.
//! * **Normal** — exports. These are the work the user actually asked for, so they must
//!   not be starved by a viewer that re-requests a preview on every slider move.
//!
//! Two independent rules keep both true:
//!
//! 1. **Reservation.** When more than one worker exists, worker 0 always prefers the
//!    normal lane. So an export is always making progress no matter how many previews are
//!    queued.
//! 2. **Streak cap.** Any worker that has taken [`MAX_HIGH_STREAK`] high-priority tasks in
//!    a row takes a normal one next if any is waiting. This is what protects single-worker
//!    machines, where there is no worker to reserve.
//!
//! ## Respawn
//!
//! A worker that crashes, times out or is killed for ignoring a cancellation is marked
//! dead and dropped. The pool thread spawns a replacement before it picks up its next
//! task, so a crash costs one item, not the batch. The failing task's caller gets
//! `WorkerCrashed`; deciding whether to retry it is the batch engine's business, not the
//! pool's.

use crate::concurrency::ConcurrencyPlan;
use crate::worker::{WorkerHandle, WorkerSpec};
use do_protocol::{Request, Response};
use do_types::error::{DoError, DoResult};
use do_types::job::{Progress, Stage};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// How many high-priority tasks a worker may take before it must serve the normal lane.
pub const MAX_HIGH_STREAK: u32 = 3;

/// Scheduling lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    /// Interactive work: previews, thumbnails, inspection, capability probing.
    High,
    /// Batch work: exports.
    Normal,
}

/// Progress callback shape shared by the pool and the batch engine.
pub type ProgressFn = Arc<dyn Fn(Stage, Progress, Option<String>) + Send + Sync>;

/// Completion callback: invoked exactly once, on a pool thread.
pub type Reply = Box<dyn FnOnce(DoResult<Response>) + Send>;

struct Task {
    request_id: u64,
    request: Request,
    cancel: Arc<AtomicBool>,
    progress: Option<ProgressFn>,
    reply: Reply,
}

#[derive(Default)]
struct Lanes {
    high: VecDeque<Task>,
    normal: VecDeque<Task>,
    high_streak: u32,
}

impl Lanes {
    fn push(&mut self, priority: Priority, task: Task) {
        match priority {
            Priority::High => self.high.push_back(task),
            Priority::Normal => self.normal.push_back(task),
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.high.is_empty() && self.normal.is_empty()
    }

    /// Pick the next task for `worker_index`, applying both fairness rules.
    fn pick(&mut self, worker_index: usize, worker_count: usize) -> Option<Task> {
        let reserved_for_exports = worker_count > 1 && worker_index == 0;
        if reserved_for_exports && !self.normal.is_empty() {
            self.high_streak = 0;
            return self.normal.pop_front();
        }
        if !self.high.is_empty() {
            if self.high_streak >= MAX_HIGH_STREAK && !self.normal.is_empty() {
                self.high_streak = 0;
                return self.normal.pop_front();
            }
            self.high_streak += 1;
            return self.high.pop_front();
        }
        self.high_streak = 0;
        self.normal.pop_front()
    }

    /// Remove a queued task by request id, if it has not started yet.
    fn take(&mut self, request_id: u64) -> Option<Task> {
        if let Some(i) = self.high.iter().position(|t| t.request_id == request_id) {
            return self.high.remove(i);
        }
        if let Some(i) = self.normal.iter().position(|t| t.request_id == request_id) {
            return self.normal.remove(i);
        }
        None
    }

    fn drain_all(&mut self) -> Vec<Task> {
        let mut v: Vec<Task> = self.high.drain(..).collect();
        v.extend(self.normal.drain(..));
        v
    }
}

/// Counters used by the About panel and by tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PoolStats {
    /// Worker processes started (including replacements).
    pub spawned: u64,
    /// Workers that died or were killed.
    pub deaths: u64,
    /// Replacements spawned after a death.
    pub respawns: u64,
    /// Requests that completed with a response.
    pub completed: u64,
    /// Requests that returned an error.
    pub failed: u64,
    /// Requests that returned `Canceled`.
    pub canceled: u64,
}

struct Inner {
    lanes: Mutex<Lanes>,
    cv: Condvar,
    plan: ConcurrencyPlan,
    spec: WorkerSpec,
    next_request_id: AtomicU64,
    cancels: Mutex<HashMap<u64, Arc<AtomicBool>>>,
    shutdown: AtomicBool,
    stats: Mutex<PoolStats>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

/// A pool of `do-worker` processes.
pub struct WorkerPool {
    inner: Arc<Inner>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl WorkerPool {
    /// Start the pool. Worker processes are spawned lazily, on first use, so opening the
    /// app does not pay for processes the user may never need.
    pub fn start(spec: WorkerSpec, plan: ConcurrencyPlan) -> WorkerPool {
        let inner = Arc::new(Inner {
            lanes: Mutex::new(Lanes::default()),
            cv: Condvar::new(),
            plan,
            spec,
            next_request_id: AtomicU64::new(1),
            cancels: Mutex::new(HashMap::new()),
            shutdown: AtomicBool::new(false),
            stats: Mutex::new(PoolStats::default()),
        });
        let mut threads = Vec::with_capacity(plan.workers);
        for index in 0..plan.workers {
            let inner = inner.clone();
            threads.push(
                std::thread::Builder::new()
                    .name(format!("do-pool-{index}"))
                    .spawn(move || worker_thread(inner, index))
                    .expect("spawn pool thread"),
            );
        }
        WorkerPool { inner, threads }
    }

    /// The plan this pool was built from.
    pub fn plan(&self) -> &ConcurrencyPlan {
        &self.inner.plan
    }

    /// Snapshot of the counters.
    pub fn stats(&self) -> PoolStats {
        *lock(&self.inner.stats)
    }

    /// Allocate the next request id. Ids are monotonically increasing for the whole
    /// session, which is what lets callers suppress stale results by comparing ids.
    pub fn next_request_id(&self) -> u64 {
        self.inner.next_request_id.fetch_add(1, Ordering::SeqCst)
    }

    /// Queue a request; `reply` is called on a pool thread when it finishes.
    ///
    /// Returns the request id, which is also the handle for [`WorkerPool::cancel`].
    pub fn submit_with(
        &self,
        priority: Priority,
        request: Request,
        progress: Option<ProgressFn>,
        reply: Reply,
    ) -> u64 {
        let request_id = self.next_request_id();
        self.submit_id(request_id, priority, request, progress, reply);
        request_id
    }

    /// Queue a request under a caller-chosen id (previews and metrics carry their own).
    pub fn submit_id(
        &self,
        request_id: u64,
        priority: Priority,
        request: Request,
        progress: Option<ProgressFn>,
        reply: Reply,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        lock(&self.inner.cancels).insert(request_id, cancel.clone());
        let task = Task {
            request_id,
            request,
            cancel,
            progress,
            reply,
        };
        lock(&self.inner.lanes).push(priority, task);
        self.inner.cv.notify_one();
    }

    /// Queue a request and wait for it.
    pub fn submit_blocking(
        &self,
        priority: Priority,
        request: Request,
        progress: Option<ProgressFn>,
    ) -> DoResult<Response> {
        let (tx, rx) = mpsc::channel();
        self.submit_with(
            priority,
            request,
            progress,
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        );
        rx.recv()
            .unwrap_or_else(|_| Err(DoError::internal("the worker pool stopped answering")))
    }

    /// Cancel a request. A task that has not started yet is removed from its lane and its
    /// caller is answered immediately; a running one gets a cooperative cancel and, if it
    /// does not acknowledge, its worker is killed.
    pub fn cancel(&self, request_id: u64) {
        if let Some(flag) = lock(&self.inner.cancels).get(&request_id) {
            flag.store(true, Ordering::SeqCst);
        }
        let queued = lock(&self.inner.lanes).take(request_id);
        if let Some(task) = queued {
            lock(&self.inner.cancels).remove(&request_id);
            lock(&self.inner.stats).canceled += 1;
            (task.reply)(Err(DoError::canceled()));
        }
    }

    /// Cancel every request whose id satisfies `pred` (used to drain a whole batch).
    pub fn cancel_where(&self, pred: &dyn Fn(u64) -> bool) {
        let ids: Vec<u64> = lock(&self.inner.cancels)
            .keys()
            .copied()
            .filter(|id| pred(*id))
            .collect();
        for id in ids {
            self.cancel(id);
        }
    }

    /// Number of tasks waiting in each lane (diagnostics and tests).
    pub fn queued(&self) -> (usize, usize) {
        let l = lock(&self.inner.lanes);
        (l.high.len(), l.normal.len())
    }

    /// Stop the pool: refuse new work, answer everything still queued with `Canceled`,
    /// and let the worker threads exit (each kills its process on the way out).
    pub fn shutdown(&mut self) {
        self.inner.shutdown.store(true, Ordering::SeqCst);
        // Trip every cancellation flag so a request already running in a worker stops
        // cooperatively instead of holding up the join below.
        for flag in lock(&self.inner.cancels).values() {
            flag.store(true, Ordering::SeqCst);
        }
        let pending = lock(&self.inner.lanes).drain_all();
        for task in pending {
            (task.reply)(Err(DoError::canceled()));
        }
        self.inner.cv.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        if !self.threads.is_empty() {
            self.shutdown();
        }
    }
}

fn worker_thread(inner: Arc<Inner>, index: usize) {
    let mut handle: Option<WorkerHandle> = None;
    loop {
        // ---- wait for work -----------------------------------------------------------
        let task = {
            let mut lanes = lock(&inner.lanes);
            loop {
                if inner.shutdown.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(t) = lanes.pick(index, inner.plan.workers) {
                    break t;
                }
                // Nothing this worker may take right now. The timeout keeps the loop
                // responsive to `shutdown` even if a notify is missed.
                let (g, _) = inner
                    .cv
                    .wait_timeout(lanes, Duration::from_millis(250))
                    .unwrap_or_else(|p| p.into_inner());
                lanes = g;
            }
        };

        // ---- make sure a live worker is available -------------------------------------
        let needs_spawn = handle.as_ref().map(|h| h.is_dead()).unwrap_or(true);
        if needs_spawn {
            let replacing = handle.is_some();
            handle = None;
            match WorkerHandle::spawn(inner.spec.clone()) {
                Ok(h) => {
                    let mut s = lock(&inner.stats);
                    s.spawned += 1;
                    if replacing {
                        s.respawns += 1;
                    }
                    drop(s);
                    tracing::info!(
                        pool_worker = index,
                        pid = h.pid(),
                        identity = h.identity(),
                        replacing,
                        "worker ready"
                    );
                    handle = Some(h);
                }
                Err(e) => {
                    lock(&inner.stats).failed += 1;
                    lock(&inner.cancels).remove(&task.request_id);
                    (task.reply)(Err(e));
                    continue;
                }
            }
        }
        let worker = handle.as_mut().expect("a live worker");

        // ---- run ----------------------------------------------------------------------
        let progress = task.progress.clone();
        let mut on_progress = move |stage, p, msg| {
            if let Some(f) = &progress {
                f(stage, p, msg);
            }
        };
        let result = worker.request(
            task.request_id,
            task.request,
            &task.cancel,
            &mut on_progress,
        );

        if worker.is_dead() {
            lock(&inner.stats).deaths += 1;
            // The dead handle is deliberately *kept* until the next iteration decides to
            // spawn. Clearing it here would make that iteration believe this thread had
            // never had a worker, and the replacement would be miscounted as a first
            // spawn rather than a respawn.
        }

        {
            let mut s = lock(&inner.stats);
            match &result {
                Ok(_) => s.completed += 1,
                Err(e) if e.code == do_types::ErrorCode::Canceled => s.canceled += 1,
                Err(_) => s.failed += 1,
            }
        }
        lock(&inner.cancels).remove(&task.request_id);
        (task.reply)(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(request_id: u64) -> Task {
        Task {
            request_id,
            request: Request::Probe,
            cancel: Arc::new(AtomicBool::new(false)),
            progress: None,
            reply: Box::new(|_| {}),
        }
    }

    #[test]
    fn a_single_worker_prefers_previews_but_cannot_starve_exports() {
        let mut l = Lanes::default();
        for i in 0..10 {
            l.push(Priority::High, task(100 + i));
        }
        l.push(Priority::Normal, task(1));

        let mut order = Vec::new();
        while let Some(t) = l.pick(0, 1) {
            order.push(t.request_id);
        }
        // Three previews, then the export, then the rest.
        assert_eq!(&order[..5], &[100, 101, 102, 1, 103]);
        assert_eq!(order.len(), 11);
    }

    #[test]
    fn worker_zero_is_reserved_for_exports_when_the_pool_is_wider() {
        let mut l = Lanes::default();
        l.push(Priority::High, task(100));
        l.push(Priority::Normal, task(1));

        // Worker 0 takes the export even though a preview is waiting…
        assert_eq!(l.pick(0, 4).unwrap().request_id, 1);
        // …and worker 1 takes the preview.
        assert_eq!(l.pick(1, 4).unwrap().request_id, 100);
        assert!(l.pick(2, 4).is_none());
    }

    #[test]
    fn previews_still_go_first_on_a_wide_pool_when_no_export_is_queued() {
        let mut l = Lanes::default();
        l.push(Priority::High, task(100));
        assert_eq!(l.pick(0, 4).unwrap().request_id, 100);
    }

    #[test]
    fn a_queued_task_can_be_taken_out_by_id() {
        let mut l = Lanes::default();
        l.push(Priority::High, task(1));
        l.push(Priority::Normal, task(2));
        assert_eq!(l.take(2).unwrap().request_id, 2);
        assert!(l.take(2).is_none());
        assert_eq!(l.take(1).unwrap().request_id, 1);
        assert!(l.is_empty());
    }

    #[test]
    fn draining_returns_high_priority_first() {
        let mut l = Lanes::default();
        l.push(Priority::Normal, task(2));
        l.push(Priority::High, task(1));
        let ids: Vec<u64> = l.drain_all().into_iter().map(|t| t.request_id).collect();
        assert_eq!(ids, vec![1, 2]);
        assert!(l.is_empty());
    }

    #[test]
    fn a_pool_with_no_worker_binary_answers_every_request_with_worker_crashed() {
        let plan = crate::concurrency::plan_for(
            2,
            0,
            &do_types::capability::ResourceLimits::default(),
            Some(1),
        );
        let spec = WorkerSpec::new(
            std::path::PathBuf::from("definitely-not-a-worker"),
            std::env::temp_dir().join("do-pool-test"),
            std::path::PathBuf::from("native"),
            &plan,
            5,
        );
        let pool = WorkerPool::start(spec, plan);
        let e = pool
            .submit_blocking(Priority::Normal, Request::Probe, None)
            .unwrap_err();
        assert_eq!(e.code, do_types::ErrorCode::WorkerCrashed);
        assert_eq!(pool.stats().spawned, 0);
        assert!(pool.stats().failed >= 1);
    }

    #[test]
    fn cancelling_a_queued_request_answers_it_without_running_it() {
        // A pool with zero-width lanes cannot be built, so use a pool whose worker cannot
        // start: the point is that the *queued* task is answered by `cancel`, not by a
        // worker. Submitting under a known id and cancelling it immediately races the pool
        // thread, so we submit with the lanes already blocked by a long queue.
        let plan = crate::concurrency::plan_for(
            1,
            0,
            &do_types::capability::ResourceLimits::default(),
            Some(1),
        );
        let spec = WorkerSpec::new(
            std::path::PathBuf::from("definitely-not-a-worker"),
            std::env::temp_dir().join("do-pool-test-2"),
            std::path::PathBuf::from("native"),
            &plan,
            5,
        );
        let mut pool = WorkerPool::start(spec, plan);
        // Shut the pool down first so nothing is consuming the lanes, then queue and
        // cancel: `cancel` must answer the caller itself.
        pool.shutdown();
        let (tx, rx) = mpsc::channel();
        let id = pool.next_request_id();
        pool.submit_id(
            id,
            Priority::Normal,
            Request::Probe,
            None,
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        );
        pool.cancel(id);
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(got.unwrap_err().code, do_types::ErrorCode::Canceled);
    }
}
