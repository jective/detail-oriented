# ADR 0009 — Scheduler policy: concurrency, priority, cancellation and worker lifecycle

**Status:** accepted (2026-09-08)
**Owner:** workstream C (`crates/do-scheduler`, `crates/do-worker`)

## Context

The app must keep a slider responsive while a batch of 20 000 files is running, on machines
from a single-core laptop to a 64-core workstation, using codecs that crash, hang and
allocate unpredictably (ADR 0001). The pieces that need a policy, and the failure each
policy exists to prevent:

| Question                             | Failure it prevents                                             |
| ------------------------------------ | --------------------------------------------------------------- |
| How many workers × how many threads? | thrashing, or leaving 60 of 64 cores idle                       |
| Which request runs next?             | a preview stuck behind 4 000 queued exports; or exports starved |
| What happens on cancel?              | a "cancelled" batch that keeps writing files for another minute |
| What happens when a worker dies?     | one bad image ending the session                                |
| What happens when a worker hangs?    | a batch that never finishes and a UI that cannot say why        |
| What does pause mean?                | a half-written file, or a promise the UI cannot keep            |
| What survives a restart?             | re-encoding 12 000 files the user already paid for              |

## Decision

### 1. Concurrency is measured, not configured

[`ConcurrencyPlan::measure`] derives `workers × codec_threads_per_worker` from the machine:

- **CPU rule.** `workers ≈ ⌈cores / 3⌉` and `codec_threads_per_worker ≈ 3`, so
  `workers × threads` lands near the core count rather than above it. A 12-core machine
  gets **4 × 3**; a single-core machine gets **1 × 1** (never 0, and never 1 × 3, which
  would make libvips' pool fight the scheduler for the one core).
- **Memory rule.** Each worker is budgeted a share of _three quarters_ of total RAM; the
  last quarter is left for the OS, the webview and the page cache. If the memory share per
  worker would fall below the floor a decode needs, the worker count is reduced until it
  does not. On a small machine memory is therefore the binding constraint, and the plan
  says so in [`ConcurrencyPlan::describe`], which the About panel prints verbatim.
- **Unknown memory** (a platform where `sysinfo` reports nothing) falls back to the CPU
  rule alone rather than guessing a number.

`VIPS_CONCURRENCY` is passed to each worker as `codec_threads_per_worker`, which is the only
parallelism _inside_ a worker (ADR 0001 §Consequences).

An explicit thread request is honoured exactly, because a user who has measured their own
machine is a better authority than a heuristic.

### 2. Two priority lanes, with a reserved worker rather than pre-emption

Requests carry `Priority::High` (interactive: preview, metrics, thumbnail, inspect) or
`Priority::Normal` (batch export, target search). The pool drains high priority first —
but a **pool wider than one worker reserves worker 0 for exports**. That is what stops the
two obvious failures at once:

- without lanes, a preview queues behind every export and the UI feels broken;
- with lanes but no reservation, a user dragging a quality slider issues previews faster
  than they complete and the batch never advances.

On a **single-worker** pool there is nothing to reserve, so previews go first but an export
that is already queued cannot be indefinitely deferred; the tests
`a_single_worker_prefers_previews_but_cannot_starve_exports` and
`worker_zero_is_reserved_for_exports_when_the_pool_is_wider` pin both halves.

### 3. Cancellation is three mechanisms, in order

1. **Drain.** Queued requests are answered `Canceled` immediately, without being run. A
   cancel of a 2 000-item batch is therefore instant for the 1 998 items not yet started.
2. **Cooperative.** The in-flight request gets a `Cancel { request_id }` frame; the worker's
   stdin reader thread trips the token while the codec is running, and the pipeline checks
   it at codec-defined checkpoints (ADR 0003 §Cancellation).
3. **Kill after grace.** A worker that has not acknowledged within the grace period is
   terminated. The app owns the scratch directory, so its partial artifacts are removed by
   the app, and the worker is replaced.

A cancelled item is never reported as failed, and **nothing is written** for it: the commit
step polls the same flag before it renames (ADR 0008 §3).

### 4. A worker crash costs one item; a worker hang costs one deadline

- **Crash.** The pool notices the closed pipe, answers the in-flight request with
  `WorkerCrashed` (carrying the tail of that worker's stderr, from a bounded ring buffer),
  and spawns a replacement. The batch continues with the next item.
- **Hang.** Every request carries a deadline derived from `ResourceLimits::max_worker_seconds`.
  On expiry the worker is killed — not asked — and replaced, because a wedged codec cannot
  be trusted to answer anything.
- **A worker that never handshakes** is reported as a start-up failure rather than waited on
  forever, which is what a missing or mismatched `do-worker` binary looks like.

Every one of these paths is exercised against a **real child process** (`fake_worker`, built
as a cargo example) with crash, hang, slow and ignore-cancel modes; an in-process double
would test none of the process behaviour that matters here.

### 5. Pause is _between files_, and says so

`batch_pause` stops the scheduler from starting the next item. An item already being encoded
runs to completion. The alternative — killing the worker mid-encode — would throw away work
and, worse, would make "pause" mean "maybe lose this file". The UI wording follows the
mechanism, not the other way round.

### 6. Retry-failed never redoes successes

`batch_retry_failed(job_id)` starts a **new** job containing only the items whose terminal
stage was `Failed`, read from the journal. Items that completed, were skipped or were
cancelled are not included, so a retry after a full disk cannot re-encode and re-write the
files that already succeeded. Retrying a job with no failures is refused rather than
producing an empty job.

### 7. The journal is SQLite, and resume revalidates every source

Each job records its items (source path, size, mtime, BLAKE3 digest, settings JSON, masks
JSON) and each terminal result, so:

- `batch_status` can answer authoritatively after a webview reload (`last_seq` is the
  watermark; ADR 0003 §5);
- `journal_resume` can restart an interrupted job, but **only after revalidating each
  remaining source** by size, mtime and digest. A source that changed is _not_ resumed and
  is reported in the reload report: re-encoding a file that is no longer the file the
  settings were chosen for would produce an output the user never approved.

A journal that cannot be opened degrades to memory-only with a warning, rather than
refusing to run: losing resumability is much less bad than losing the session.

### 8. Progress is a per-job monotonic sequence, not a timer

Every `ProgressEvent` carries a `seq` from one session-wide counter. The frontend drops
anything not newer than what it has, so out-of-order delivery across worker threads cannot
move a bar backwards, and reconciliation after a reconnect is a snapshot plus a watermark
rather than an unbounded replay log.

### 9. Reports are data, not spreadsheets waiting to execute

JSON and CSV reports are generated from the journalled results. Every CSV field that can
contain user text (file names, error messages, engine notes) is checked for a formula
leader (`=`, `+`, `-`, `@`, tab, CR) and prefixed with `'` when it has one, and quoted per
RFC 4180. Numbers the app produces itself are **not** prefixed, so a negative saving stays a
negative number rather than becoming text.

## Consequences

- A machine's plan is visible and explainable (`describe()`), so a "why is it slow" report
  starts from a fact rather than a guess.
- Interactive latency is bounded by one export's worth of work on a single-worker machine.
  That is the price of not pre-empting a running encode, and it is the right price: killing
  a half-finished encode to show a preview 300 ms sooner wastes the user's CPU.
- Worker replacement means a session can outlive an arbitrary number of codec crashes, at
  the cost of ~100–300 ms of spawn and handshake per replacement.
- The scratch directory is the app's, not the worker's. Every kill path therefore has a
  clean-up owner, and a crashed _app_ leaves scratch behind which the next launch sweeps.

## Evidence

`cargo test -p do-scheduler` — 43 unit + 26 integration tests, all against a real child
process. The end-to-end counterpart (`tests/e2e_real_worker.rs`) runs the same engine
through the real `do-worker`; see `docs/dev/running.md`.
