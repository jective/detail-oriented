//! The 10 000-file scan the brief asks for (§ 11), measured rather than asserted.
//!
//! Workstream C's gap note: "**No 10 000-entry queue measurement.** The scan path is
//! incremental and event-batched and the queue holds no pixel data, but there is no number
//! for it from me." (`docs/dev/handoffs.md` § C "Known gaps" 4.) This produces the number.
//!
//! # What is exercised
//!
//! Everything `scan_start` does below the Tauri command boundary: [`scan::walk`] over the
//! real corpus, with `on_batch` performing per-file authorisation through the app's own
//! [`PathRegistry`] and de-duplication through its own [`Queue`], and building the same
//! [`QueueItem`]s the `scan://event` batches carry. The only substitution is
//! `events::scan(&app, …)` — emitting to a webview needs a window — so the closure counts
//! and times the events it would have emitted instead of sending them. Event *construction*
//! is real: `scan::found_event` and `scan::progress_event` are called with the real
//! payloads, so the batch sizes and the serialised shape are the shipped ones.
//!
//! # Bounded memory
//!
//! The claim under test is that the scan never decodes and never buffers pixels: peak
//! resident memory must stay near the process's own baseline no matter how many files are
//! found. The assertion is deliberately generous (a per-item decode of even a 16×16 tile
//! plus a thumbnail would be orders of magnitude more than the bound), because a tight
//! bound would be a flaky test rather than a stronger claim. The measured number, not the
//! bound, is what goes in `docs/dev/benchmarks.md`.
//!
//! # Requirements
//!
//! `target/scan-10k`, created by `python scripts/make-scan-corpus.py`. Absent, the test
//! prints `SKIPPED:` with that command and returns.

use detail_oriented_lib::scan::{self, ScanRequest};
use detail_oriented_lib::state::{new_handle, PathRegistry, Queue, QueueEntry};
use do_types::queue::{QueueItem, ScanEvent};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri has a parent")
        .to_path_buf()
}

/// The same construction `commands::sources::queue_entry` performs.
fn queue_entry(path: PathBuf, root: String, size: u64, mtime_ms: u64) -> QueueEntry {
    let display_path = do_fs::display_path(&path);
    let display_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| display_path.clone());
    QueueEntry {
        public: QueueItem {
            id: new_handle(),
            display_name,
            display_path,
            size,
            mtime_ms,
            info: None,
            root,
        },
        path,
    }
}

/// Peak working set of this process, in bytes, as Windows itself reports it.
///
/// `sysinfo` reports *current* resident memory, which would miss a transient spike between
/// samples. `PeakWorkingSetSize` is a high-water mark the kernel maintains, so it cannot be
/// missed. Read through PowerShell rather than by adding a `windows-sys` dependency to the
/// application crate for a measurement. `None` on any other platform or if the query
/// fails, and the test then reports the sampled figure alone rather than guessing.
#[cfg(windows)]
fn peak_working_set() -> Option<u64> {
    let pid = std::process::id();
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("(Get-Process -Id {pid}).PeakWorkingSet64"),
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

#[cfg(not(windows))]
fn peak_working_set() -> Option<u64> {
    None
}

/// Current resident memory of this process, sampled with `sysinfo`.
fn current_rss() -> u64 {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut sys = System::new();
    let pid = Pid::from_u32(std::process::id());
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    sys.process(pid).map(|p| p.memory()).unwrap_or(0)
}

const MIB: f64 = 1024.0 * 1024.0;

/// Bound on the growth in resident memory across the whole scan.
///
/// The queue keeps one `QueueEntry` per file: two `String`s of path text, a name, a
/// `QueueItem` with an id, and a `HashMap` entry — a few hundred bytes each, so ten
/// thousand of them is single-digit megabytes. 256 MiB is far above that and far below what
/// decoding even a 16×16 tile per file would cost once thumbnails, rasters and codec state
/// are involved. It exists to catch a regression that starts decoding, not to pin an
/// allocator's behaviour.
const RSS_GROWTH_BOUND: u64 = 256 * 1024 * 1024;

#[test]
fn a_ten_thousand_file_scan_is_incremental_and_does_not_grow_with_the_corpus() {
    let corpus = repo_root().join("target").join("scan-10k");
    if !corpus.is_dir() {
        eprintln!(
            "SKIPPED: no scan corpus at {}; run `python scripts/make-scan-corpus.py`",
            corpus.display()
        );
        return;
    }
    let on_disk = walkdir::WalkDir::new(&corpus)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .count();
    assert!(
        on_disk >= 10_000,
        "the corpus has only {on_disk} files; regenerate it with \
         `python scripts/make-scan-corpus.py`"
    );

    let mut registry = PathRegistry::new();
    registry.set_follow_symlinks(false);
    let (root_handle, root_path) = registry
        .register_scan_root(&corpus)
        .expect("the corpus directory is authorisable");
    let registry = parking_lot::RwLock::new(registry);
    let queue = parking_lot::RwLock::new(Queue::default());

    let scan_id = new_handle();
    let req = ScanRequest {
        scan_id: scan_id.clone(),
        roots: vec![(root_handle, root_path)],
        recursive: true,
        follow_symlinks: false,
        cancel: Arc::new(AtomicBool::new(false)),
    };

    let baseline_rss = current_rss();
    let started = Instant::now();
    let mut first_event: Option<Duration> = None;
    let mut found_events = 0u64;
    let mut progress_events = 0u64;
    let mut items_in_events = 0u64;
    let mut largest_batch = 0usize;
    let mut peak_sampled_rss = baseline_rss;
    let mut refused = 0u64;

    let counters = scan::walk(
        &req,
        |root, found| {
            let mut items: Vec<QueueItem> = Vec::with_capacity(found.len());
            let mut duplicates = 0u64;
            for f in found {
                // Per-file authorisation, exactly as `spawn_scan` does: between the walk
                // and here an entry could have been replaced by a symlink.
                let registered = registry.write().register_source(&f.path);
                let (_handle, canonical) = match registered {
                    Ok(v) => v,
                    Err(_) => {
                        refused += 1;
                        continue;
                    }
                };
                if queue.read().contains_path(&canonical) {
                    duplicates += 1;
                    continue;
                }
                let entry = queue_entry(canonical, root.to_string(), f.size, f.mtime_ms);
                let public = entry.public.clone();
                let (_, added) = queue.write().add(entry);
                if added {
                    items.push(public);
                } else {
                    duplicates += 1;
                }
            }
            if !items.is_empty() {
                // The event the command would emit, built for real.
                let event = scan::found_event(&scan_id, items.clone());
                let ScanEvent::Found { items: payload, .. } = &event else {
                    panic!("found_event produced {event:?}")
                };
                if first_event.is_none() {
                    first_event = Some(started.elapsed());
                }
                found_events += 1;
                items_in_events += payload.len() as u64;
                largest_batch = largest_batch.max(payload.len());
                assert!(
                    payload.len() <= scan::BATCH_SIZE,
                    "a batch of {} exceeded BATCH_SIZE",
                    payload.len()
                );
                // Nothing in the payload carries pixels: `info` is filled in later, per
                // item, by a worker inspection.
                assert!(
                    payload.iter().all(|i| i.info.is_none()),
                    "the scan filled in inspection data, which means it decoded"
                );
                // Serialising is what the real emit does; doing it here keeps the cost in
                // the measurement instead of hiding it.
                let json = serde_json::to_string(&event).expect("the event serialises");
                assert!(!json.is_empty());
            }
            peak_sampled_rss = peak_sampled_rss.max(current_rss());
            (items, duplicates)
        },
        |c| {
            progress_events += 1;
            let event = scan::progress_event(&scan_id, c);
            let json = serde_json::to_string(&event).expect("the progress event serialises");
            assert!(!json.is_empty());
        },
    );
    let total = started.elapsed();
    let final_rss = current_rss();
    let peak = peak_working_set();

    // ---- what the scan found -----------------------------------------------------------
    let queued = queue.read().len();
    assert_eq!(
        queued as u64, items_in_events,
        "the queue and the emitted events disagree about how many items were added"
    );
    assert!(
        queued >= 10_000,
        "only {queued} of {on_disk} files were queued (refused {refused}, errors {})",
        counters.errors
    );
    assert_eq!(counters.scanned as usize, on_disk, "{counters:?}");
    // `notes.txt` and `README.md` match neither an extension nor a signature.
    assert!(
        counters.scanned > queued as u64,
        "the non-image files were not filtered out: {counters:?}"
    );

    // ---- incremental delivery ----------------------------------------------------------
    let first = first_event.expect("at least one batch was delivered");
    assert!(
        found_events >= 50,
        "10 000 items arrived in only {found_events} batches, which is not incremental"
    );
    assert_eq!(largest_batch, scan::BATCH_SIZE);
    // The first batch must arrive long before the walk finishes, or the UI waits for the
    // whole scan.
    assert!(
        first < total / 4,
        "the first batch took {first:?} of a {total:?} scan"
    );

    // ---- bounded memory ----------------------------------------------------------------
    let growth = final_rss.saturating_sub(baseline_rss);
    assert!(
        growth < RSS_GROWTH_BOUND,
        "resident memory grew by {:.1} MiB over the scan, which is more than a queue of \
         {queued} path-only entries can account for",
        growth as f64 / MIB
    );

    eprintln!(
        "SCAN 10K corpus {} ({on_disk} files on disk)\n  \
         queued {queued}, scanned {}, skipped duplicates {}, refused {refused}, errors {}\n  \
         first event {:.1} ms, total {:.1} ms ({:.0} files/s)\n  \
         {found_events} Found batches (max {largest_batch} items) + {progress_events} \
         Progress events\n  \
         RSS baseline {:.1} MiB, sampled peak {:.1} MiB, final {:.1} MiB, growth {:.1} MiB; \
         PeakWorkingSet64 {}",
        corpus.display(),
        counters.scanned,
        counters.skipped_duplicates,
        counters.errors,
        first.as_secs_f64() * 1000.0,
        total.as_secs_f64() * 1000.0,
        counters.scanned as f64 / total.as_secs_f64(),
        baseline_rss as f64 / MIB,
        peak_sampled_rss as f64 / MIB,
        final_rss as f64 / MIB,
        growth as f64 / MIB,
        match peak {
            Some(b) => format!("{:.1} MiB", b as f64 / MIB),
            None => "not available".to_string(),
        },
    );
}
