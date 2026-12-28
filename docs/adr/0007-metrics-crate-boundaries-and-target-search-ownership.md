# ADR 0007 — Metrics crate boundaries and where Optimize-to-Target lives

Status: accepted
Date: 2026-09-08
Workstream: F (quality metrics, difference maps, Optimize-to-Target)
Supersedes: nothing. Amends the placement implied by `docs/dev/milestones.md` for F only.

## Context

Three decisions had to be made while implementing `do-metrics` and Optimize-to-Target, and
each one departs from the obvious reading of the workstream brief. They are recorded here
because a later reader will otherwise assume the obvious thing was tried and forgotten.

1. **`do-metrics` was expected to reuse `do_codecs::helper`** for spawning the libjxl
   reference tools. An earlier draft of `do-metrics` did exactly that.
2. **The brief for F asked for `do_pipeline::target::search`** and for a new
   `Request::TargetSearch` frame in `do-protocol`. Meanwhile workstream C had already
   implemented a complete, tested target search in `src-tauri/src/target.rs`, driven from the
   app, and had documented in that file's header why `do-protocol` deliberately has no
   `TargetSearch` request.
3. **The brief asked for a "documented linear path"** using source-referred buffers
   alongside the display-referred ones.

## Decision 1 — `do-metrics` does not depend on `do-codecs`

`do-metrics` carries its own managed process runner (`crates/do-metrics/src/proc.rs`) and
does not depend on `do-codecs`.

### Why

- **A metric is not a codec.** Running `ssimulacra2.exe` needs an executable path, an
  argument array, a timeout and a cancellation flag. Nothing else in `do-codecs` — MozJPEG,
  libwebp, libjxl, imagequant, resvg, the whole `image` tree — is used or wanted, and a
  dependency edge for a process spawn drags all of it into every build and test of this
  crate.
- **Testability.** `do-metrics` builds and tests against `do-types` and `png` alone. When
  this was implemented `do-codecs` was mid-construction and would not compile; had the edge
  existed, no metric could have been measured or tested that day. That was the trigger, but
  it is not the justification: the justification is that the crate has no business being
  unable to build because a codec adapter is unfinished.

### Cost, accepted knowingly

There are now two implementations of "spawn a console tool safely" in the tree:
`do_codecs::helper` and `do_metrics::proc`. That duplication is real and is recorded in
`docs/dev/handoffs.md` § F with a proposal to fold both into one small crate (`do-proc`)
that `do-codecs`, `do-metrics` and anything else can depend on. Until someone does that, the
two are kept **semantically identical** — the same `ErrorCode` for the same situation
(`UnsupportedByEngine` for a missing executable, `HelperFailed` for a non-zero exit,
`LimitExceeded` for a timeout, `Canceled` for cancellation) — so behaviour never depends on
which runner a caller happened to reach.

Two divergences were introduced deliberately in `do_metrics::proc` and should be carried
back if the crates are merged:

- **Failure excerpts quote stdout as well as stderr.** The libjxl metric tools print
  `Could not decode distorted image: …` and `Image size mismatch.` on **stdout**. An
  stderr-only excerpt shows the user an empty reason. Verified against the shipped binaries.
- **Kill paths do not join the reader threads.** Draining threads append into shared buffers
  so a timeout or cancellation can take whatever arrived and return immediately. Joining
  defeats the timeout: a killed process can leave the pipe open through a grandchild that
  inherited the handle, and the reader then blocks until that unrelated process exits. This
  was observed as a 29-second "300 ms timeout" before the fix, and is now covered by a test.

## Decision 2 — one search strategy, two hosts; no `Request::TargetSearch`

- The search **strategy** lives in `do_metrics::search`: the axis, the bracketing, the
  bisection, the two-sided narrowing, the neighbour verification, the budgets. It depends on
  `do-types` only and is unit-tested against scripted encoders, including deliberately
  non-monotone ones.
- `do_pipeline::target` is a **host**: it turns each candidate into a real complete encode
  through `do_pipeline::preview` and a real measurement through `do_metrics::measure_with`.
  It re-exports the strategy's vocabulary so both hosts provably use one axis.
- `src-tauri/src/target.rs` (workstream C) is the **other host**, and is the one wired up in
  the application today.
- **`do-protocol` gains no `TargetSearch` request.**

### Why no protocol frame

C's reasoning, recorded in `src-tauri/src/target.rs`, is sound: a search is a _loop_ of
ordinary preview and metrics requests, and keeping the loop in the app means every candidate
takes exactly the interactive code path, a worker that dies on one candidate costs that
candidate rather than the search, and the search competes fairly for workers instead of
monopolising one.

Adding a protocol variant that nothing dispatches would be a decorative control — precisely
what the project's engineering rules forbid. `Request::Metrics(MetricsRequest)` and
`Response::Measured` already exist and already carry everything a search host needs.

### Why the strategy is not simply left in `src-tauri`

Two reasons, and neither is theoretical:

- A batch job should be able to run a search without round-tripping through the UI process.
  `do_pipeline::target::search` provides that.
- C's version, correctly documented as a bisection, **assumes monotonicity**: `lo` is
  known-satisfying, `hi` known-failing, and it refines between them. That assumption fails in
  two ways this workstream is required to handle — a locally non-monotone encoder, and a
  two-sided target whose feasible band falls entirely between two probes. The second is not a
  corner case: it fired on the first real end-to-end run (SSIMULACRA2 ≥ 70 under 200 000
  bytes on `photo_synthetic_1024x768.png`), where a pure bisection reports _infeasible_ and
  the correct answer is quality 91 at 186 503 bytes.

So the strategy was written once, in a crate both hosts can reach, with the monotonicity
assumption removed. `docs/dev/handoffs.md` § F asks C2 to replace the body of
`src-tauri/src/target.rs::search` with a call into it; C's `Measure` trait, `Encoded` struct
and request builders were kept API-compatible on purpose so that change is small.

### Consequence: the direction token is a contract

C's code decides which way a quality floor points by comparing `MetricScore::direction`
against the literal `"lower_is_better"`. `do-metrics` therefore emits exactly
`"higher_is_better"` / `"lower_is_better"` (exported as `do_metrics::HIGHER_IS_BETTER` and
`LOWER_IS_BETTER`), and both crates have tests asserting the tokens. If these ever drift
apart, every quality constraint in the application silently inverts, which is why the field
is read rather than inferred from the metric id — and why it is prose nowhere.

## Decision 3 — no linear path, rather than a fabricated one

All measurements are made on display-referred sRGB 8-/16-bit samples. This is the correct
domain for the two reference tools (both convert internally from the stated sRGB) and the
conventional domain for PSNR-Y.

A linear-light PSNR variant would need source-referred buffers. `PreviewResult` has
`output_samples` and `reference_samples` fields for them, and `do_pipeline::preview` sets
both to `None` in this build. Rather than add `MetricsBuffers` fields nothing can fill, or
measure a "linear" metric on display data, the option is **absent** and the gap is documented
in `docs/user/metrics.md` § 11 and in `docs/dev/handoffs.md` § F as needing B's
source-referred buffers first.

## Consequences

- `do-metrics` is buildable and testable in isolation; 94 unit/integration tests run against
  the real libjxl tools with no codec crate present.
- `do-pipeline` gains a dependency on `do-metrics` (one direction only — `do-metrics` does
  not depend on `do-pipeline`, so there is no cycle).
- One duplicated process runner, tracked with a proposed fix.
- One search strategy in the tree, currently with one live host and one library host, and a
  handoff to converge them.
- No `do-types` or `do-protocol` schema changes were needed for any of this, so no TypeScript
  bindings changed and workstream D's `FakeIpc` needs no update from F.
