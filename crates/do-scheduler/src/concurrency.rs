//! Adaptive concurrency planning.
//!
//! The failure mode this exists to prevent is the obvious one: running as many image jobs
//! as there are cores, each with a fully multithreaded encoder, so that
//! `workers × codec_threads` is quadratic in the core count and the machine thrashes.
//!
//! The plan is therefore chosen so that **`workers × codec_threads ≈ logical CPUs`** and
//! **`workers × per-worker memory budget ≤ 75 % of physical RAM`**, whichever is smaller.
//!
//! ```text
//! target_threads  = requested, else round(sqrt(cpus))          # balanced split
//! workers_by_cpu  = clamp(cpus / target_threads, 1, cpus)
//! workers_by_mem  = max(1, (0.75 × RAM) / worker_memory_budget)
//! workers         = clamp(min(workers_by_cpu, workers_by_mem), 1, cpus)
//! codec_threads   = max(1, cpus / workers)                     # VIPS_CONCURRENCY
//! ```
//!
//! `round(sqrt(cpus))` is the balanced point of `workers × threads = cpus`: it gives 1×1
//! on a single core, 2×2 on a quad core, 4×3 on twelve, 6×5 on thirty-two. Users who want
//! a different trade-off (one worker with every core, for a single huge image; or many
//! single-threaded workers, for thousands of small ones) set `codec_threads` explicitly
//! and the first two lines honour it exactly.
//!
//! `codec_threads` is passed to each worker as `VIPS_CONCURRENCY`, which is the variable
//! libvips reads when it builds its thread pool. Codecs that do their own threading
//! (aom through `avifenc -j`, libjxl) are given the same number by the adapters.

use do_types::capability::ResourceLimits;

/// Fraction of physical memory the scheduler is willing to plan against, leaving the rest
/// for the OS, the webview and the rest of the app.
pub const MEMORY_HEADROOM: f64 = 0.25;

/// A concrete plan for this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConcurrencyPlan {
    /// Number of `do-worker` processes to keep alive.
    pub workers: usize,
    /// Value of `VIPS_CONCURRENCY` (and the codec adapters' thread count) per worker.
    pub codec_threads_per_worker: usize,
    /// Soft memory budget handed to each worker, in bytes.
    pub worker_memory_budget: u64,
    /// Total memory the scheduler plans against (physical RAM minus the headroom).
    pub total_memory_budget: u64,
}

impl ConcurrencyPlan {
    /// `workers × codec_threads_per_worker`: the number of codec threads that can run at
    /// once across the whole pool.
    pub fn total_codec_threads(&self) -> usize {
        self.workers * self.codec_threads_per_worker
    }

    /// One-line description for the About panel and the batch report.
    pub fn describe(&self) -> String {
        format!(
            "{} worker{} × {} codec thread{} ({} per worker of a {} budget)",
            self.workers,
            if self.workers == 1 { "" } else { "s" },
            self.codec_threads_per_worker,
            if self.codec_threads_per_worker == 1 {
                ""
            } else {
                "s"
            },
            bytes_short(self.worker_memory_budget),
            bytes_short(self.total_memory_budget),
        )
    }
}

fn bytes_short(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i + 1 < UNITS.len() {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", UNITS[i])
}

/// Compute a plan from explicit machine facts. Pure, so it is unit-tested for the shapes
/// that matter (one core, small memory, an explicit thread request).
///
/// `cpus` is clamped to at least 1. `total_memory_bytes` of 0 (an OS that will not tell
/// us) is treated as "memory is not a constraint we can evaluate", and only the CPU rule
/// applies.
pub fn plan_for(
    cpus: usize,
    total_memory_bytes: u64,
    limits: &ResourceLimits,
    requested_codec_threads: Option<usize>,
) -> ConcurrencyPlan {
    let cpus = cpus.max(1);
    let target_threads = match requested_codec_threads {
        Some(t) => t.clamp(1, cpus),
        None => ((cpus as f64).sqrt().round() as usize).clamp(1, cpus),
    };
    let workers_by_cpu = (cpus / target_threads).clamp(1, cpus);

    let total_memory_budget = if total_memory_bytes == 0 {
        0
    } else {
        (total_memory_bytes as f64 * (1.0 - MEMORY_HEADROOM)) as u64
    };
    let per_worker_request = limits.worker_memory_budget.max(1);
    let workers_by_mem = if total_memory_budget == 0 {
        usize::MAX
    } else {
        ((total_memory_budget / per_worker_request) as usize).max(1)
    };

    let workers = workers_by_cpu.min(workers_by_mem).clamp(1, cpus);
    let codec_threads_per_worker = (cpus / workers).max(1);
    let worker_memory_budget = if total_memory_budget == 0 {
        per_worker_request
    } else {
        per_worker_request.min(total_memory_budget / workers as u64)
    };

    ConcurrencyPlan {
        workers,
        codec_threads_per_worker,
        worker_memory_budget,
        total_memory_budget,
    }
}

/// Compute a plan by measuring this machine.
pub fn plan_from_machine(
    limits: &ResourceLimits,
    requested_codec_threads: Option<usize>,
) -> ConcurrencyPlan {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    plan_for(cpus, sys.total_memory(), limits, requested_codec_threads)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn limits(worker_budget: u64) -> ResourceLimits {
        ResourceLimits {
            worker_memory_budget: worker_budget,
            ..ResourceLimits::default()
        }
    }

    #[test]
    fn single_core_machines_get_one_worker_and_one_thread() {
        let p = plan_for(1, 8 * GIB, &limits(4 * GIB), None);
        assert_eq!(p.workers, 1);
        assert_eq!(p.codec_threads_per_worker, 1);
        assert_eq!(p.total_codec_threads(), 1);
    }

    #[test]
    fn zero_cpus_reported_is_treated_as_one() {
        let p = plan_for(0, 0, &limits(4 * GIB), None);
        assert_eq!(p.workers, 1);
        assert_eq!(p.codec_threads_per_worker, 1);
    }

    #[test]
    fn the_balanced_split_keeps_total_threads_near_the_core_count() {
        for cpus in [1usize, 2, 4, 6, 8, 12, 16, 24, 32, 64, 128] {
            let p = plan_for(cpus, 256 * GIB, &limits(2 * GIB), None);
            assert!(p.workers >= 1 && p.workers <= cpus, "{cpus}: {p:?}");
            assert!(p.codec_threads_per_worker >= 1, "{cpus}: {p:?}");
            // Never oversubscribe: the whole point of the plan.
            assert!(
                p.total_codec_threads() <= cpus,
                "{cpus} cores oversubscribed by {p:?}"
            );
            // …and never leave more than a worker's worth of cores idle.
            assert!(
                p.total_codec_threads() + p.codec_threads_per_worker > cpus,
                "{cpus} cores underused by {p:?}"
            );
        }
    }

    #[test]
    fn twelve_cores_and_thirty_two_gigabytes_gives_four_by_three() {
        let p = plan_for(12, 32 * GIB, &limits(4 * GIB), None);
        assert_eq!(p.workers, 4);
        assert_eq!(p.codec_threads_per_worker, 3);
        assert_eq!(p.total_memory_budget, 24 * GIB);
        assert_eq!(p.worker_memory_budget, 4 * GIB); // 24/4 = 6 GiB available, capped at 4
    }

    #[test]
    fn memory_is_the_binding_constraint_on_a_small_machine() {
        // Twelve cores but only 4 GiB of RAM: 3 GiB of budget, 4 GiB wanted per worker.
        let p = plan_for(12, 4 * GIB, &limits(4 * GIB), None);
        assert_eq!(p.workers, 1, "{p:?}");
        assert_eq!(p.codec_threads_per_worker, 12);
        assert_eq!(p.worker_memory_budget, 3 * GIB);
        assert!(p.worker_memory_budget < 4 * GIB);
    }

    #[test]
    fn leaves_a_quarter_of_memory_alone() {
        let p = plan_for(8, 16 * GIB, &limits(GIB), None);
        assert_eq!(p.total_memory_budget, 12 * GIB);
        assert!(p.workers as u64 * p.worker_memory_budget <= p.total_memory_budget);
    }

    #[test]
    fn an_explicit_thread_request_is_honoured_exactly() {
        let p = plan_for(12, 64 * GIB, &limits(GIB), Some(12));
        assert_eq!(p.workers, 1);
        assert_eq!(p.codec_threads_per_worker, 12);

        let p = plan_for(12, 64 * GIB, &limits(GIB), Some(1));
        assert_eq!(p.workers, 12);
        assert_eq!(p.codec_threads_per_worker, 1);

        // A request larger than the machine is clamped, not obeyed blindly.
        let p = plan_for(4, 64 * GIB, &limits(GIB), Some(99));
        assert_eq!(p.workers, 1);
        assert_eq!(p.codec_threads_per_worker, 4);
    }

    #[test]
    fn unknown_memory_falls_back_to_the_cpu_rule_only() {
        // round(sqrt(8)) = 3 target threads → 8 / 3 = 2 workers → 8 / 2 = 4 threads each.
        let p = plan_for(8, 0, &limits(4 * GIB), None);
        assert_eq!(p.workers, 2);
        assert_eq!(p.codec_threads_per_worker, 4);
        assert_eq!(p.total_memory_budget, 0);
        assert_eq!(p.worker_memory_budget, 4 * GIB);
    }

    #[test]
    fn measuring_this_machine_produces_a_usable_plan() {
        let p = plan_from_machine(&ResourceLimits::default(), None);
        assert!(p.workers >= 1);
        assert!(p.codec_threads_per_worker >= 1);
        assert!(!p.describe().is_empty());
    }
}
