# Measured app-pipeline benchmarks

Every number here was **executed on this machine** by a test that is in the repository, and
the command that produces it is given. Nothing is extrapolated, and nothing is a target.
The engine-level baselines these sit above — what the bundled command-line tools do to the
same 48-megapixel input, outside the app's pipeline — are in
[`benchmarks-baseline.md`](benchmarks-baseline.md).

**Hardware / software of record:** Intel Core i7-10750H (6 cores / 12 threads, 2.6 GHz
base), 32 GB RAM, NVMe SSD, Windows 11 Pro 26200. Rust 1.96.0 (MSVC), `dev` profile
(unoptimized + debuginfo — a release build will be faster and the numbers below are
therefore an upper bound on time), libvips 8.18.6 bundle, libavif 1.4.2 tools (aom 3.14.1),
libjxl 0.12.0 tools, MozJPEG via `mozjpeg-sys` 2.2.3.

Recorded 2026-09-08 by integration pass I1. All runs used
`CARGO_TARGET_DIR=target/integ`.

> **The binary matters.** These tests prefer the `do-worker` in their own target directory
> over the staged sidecar in `src-tauri/binaries`, because an integration pass builds into a
> separate target directory and the sidecar can be older than the code under test. If you
> reproduce these numbers, `cargo build -p do-worker` into the same target directory first.

---

## 1. Directory scan at 10 000 files (brief § 11)

```pwsh
python scripts/make-scan-corpus.py                     # once; 10 003 files
CARGO_TARGET_DIR=target/integ cargo test -p detail-oriented --test scan_scale -- --nocapture
```

`src-tauri/tests/scan_scale.rs` drives `detail_oriented_lib::scan::walk` with the same
`on_batch` closure `scan_start` uses — per-file authorisation through `PathRegistry`,
de-duplication through `Queue`, real `ScanEvent` construction and serialisation. The only
substitution is the Tauri emit, which needs a window.

Corpus: `target/scan-10k`, 10 003 files across 100 subdirectories plus a 12-level nesting,
mostly 16×16 PNGs with two non-image files (`notes.txt`, `README.md`).

| Measurement                           | Value                                     |
| ------------------------------------- | ----------------------------------------- |
| Files on disk / examined              | 10 003 / 10 003                           |
| Queued                                | 10 001 (the two non-image files filtered) |
| Duplicates skipped / refused / errors | 0 / 0 / 0                                 |
| **Wall time to the first event**      | **236 ms**                                |
| **Total wall time**                   | **12.23 s** (818 files/s)                 |
| `ScanEvent::Found` batches            | 51 (largest 200 items = `BATCH_SIZE`)     |
| `ScanEvent::Progress` events          | 51                                        |
| RSS before the scan                   | 9.0 MiB                                   |
| RSS after the scan                    | 31.8 MiB (**growth 22.8 MiB**)            |
| `PeakWorkingSet64` of the process     | **32.9 MiB**                              |

**Bounded memory, and what bounds it.** The scan reads at most `SNIFF_BYTES` (32) from the
head of each candidate and never decodes; the queue holds one `QueueEntry` per file — path
text, a display name, an id — and no pixels. 22.8 MiB of growth for 10 001 entries is about
2.3 KiB per entry, which is path strings and hash-map overhead, and the test asserts the
growth stays under 256 MiB so a regression that starts decoding fails rather than merely
slowing down. The `QueueItem`s in every emitted batch are asserted to carry
`info: None`, which is the same claim stated structurally.

**Where the 12 s goes.** Not in the walk: it is ~10 000 `File::open` + 32-byte reads for
signature sniffing and ~10 000 `register_source` canonicalisations, both of which are
per-file syscalls on Windows. The interactive property the brief asks for is the 236 ms to
first paint and the 200-item batches, not the total. This is a debug build; the same work in
a release build was not measured.

## 2. Large image through the worker (brief § 11)

```pwsh
python scripts/gen-fixtures.py --large     # once, if the fixture is absent
CARGO_TARGET_DIR=target/integ cargo test -p do-scheduler --test e2e_real_worker -- --nocapture the_large_8000
```

Source: `fixtures/generated/large_8000x6000_q90.jpg`, 8000×6000, 15 333 607 bytes. Both
exports go through the real `do-worker` child process and are committed by
`do_fs::writer::commit`. Concurrency plan: 2 workers × 3 codec threads.

| Destination                | Output bytes  | Worker-reported | Wall (batch start → finished) |
| -------------------------- | ------------- | --------------- | ----------------------------- |
| JPEG q85 (MozJPEG)         | **8 134 464** | 11 639 ms       | **11.7 s**                    |
| AVIF, application defaults | **7 219 807** | 13 565 ms       | **13.6 s**                    |

Worker memory across both exports:

| Measurement                                     | Value        |
| ----------------------------------------------- | ------------ |
| Largest RSS sampled at 100 ms (`sysinfo`)       | 989 MiB      |
| `PeakWorkingSet64` of `do-worker` after the run | **1058 MiB** |

48 megapixels at 3 channels is 144 MB at 8 bits and 576 MB as a float working copy, so
~1 GiB for decode + a float processing copy + the encoder's own state is the expected order
and matches the note in `benchmarks-baseline.md`. It is also why ADR 0009's plan counts codec
threads and a per-worker memory budget rather than items.

Cross-reference to the engine baseline for the same file (release-mode command-line tools,
no pipeline): `vips` MozJPEG q85 5.11–5.47 s, `avifenc -q 60 -s 6` 5.63 s. The app's
debug-build pipeline adds decode, orientation, colour management and verification on top of
that.

## 3. Metrics on an exact preview

```pwsh
CARGO_TARGET_DIR=target/integ cargo test -p detail-oriented --test real_worker_paths -- --nocapture
```

`photo_synthetic_1024x768.png` → JPEG at application defaults, exact preview
(**123 842 bytes**, byte-identical to the export), scored on the full image, composited on
black, by the pinned libjxl 0.12.0 tools:

| Metric      | Value                       |
| ----------- | --------------------------- |
| SSIMULACRA2 | **67.43**                   |
| Butteraugli | **3.016** max, 1.377 3-norm |
| PSNR        | **32.90 dB** (sRGB 8-bit)   |

Difference maps produced and read back from scratch: Butteraugli (`--distmap`, legend
0.236–3.016 in Butteraugli distance units) and absolute RGB (legend 0.0–1.0). Both artifacts
were checked to exist on disk at the reported size and at the geometry that was compared.
Worker-reported time **1 866 ms**, wall 1 943 ms — three tool invocations plus PSNR.

## 4. Optimize-to-target through the app's own host

Same command as § 3. `photo_synthetic_1024x768.png`, JPEG, **≤ 200 000 bytes and
SSIMULACRA2 ≥ 70** — the two-sided case, where the feasible band lies between two coarse-grid
points.

Answer: **quality 91, 186 503 bytes, SSIMULACRA2 74.30**, found in **10 candidates / 13.1 s**
and re-checked by re-encoding and re-measuring (identical bytes, identical score, identical
cache key). The measured curve:

| Quality | Bytes   | SSIMULACRA2 | Feasible         |
| ------- | ------- | ----------- | ---------------- |
| 1       | 2 864   | −71.13      | no (quality)     |
| 26      | 12 805  | 14.81       | no (quality)     |
| 51      | 29 662  | 39.91       | no (quality)     |
| 75      | 72 875  | 59.33       | no (quality)     |
| 88      | 150 012 | 70.73       | **yes**          |
| **91**  | 186 503 | **74.30**   | **yes — winner** |
| 92      | 203 067 | 75.43       | no (size)        |
| 93      | 224 197 | 77.19       | no (size)        |
| 94      | 247 772 | 78.60       | no (size)        |
| 100     | 534 499 | 88.45       | no (size)        |

Quality 92 and 93 are the verification phase's neighbour probes: they were measured, they
failed, and the result therefore says "verified" rather than "not verified". Nothing above 94
was measured and the notes do not claim otherwise.

## 5. Mixed real-codec batch (8 items)

```pwsh
CARGO_TARGET_DIR=target/integ cargo test -p do-scheduler --test e2e_real_worker -- --nocapture a_mixed_eight
```

Eight items, one per engine family, through the real worker in **1.3 s wall** (2 workers).
Sizes and verifications are in [`status-2026-09.md`](status-2026-09.md) § ⟨C⟩; every item reached `Complete`,
every engine reported a non-empty version, and every declared lossless or reversible contract
was demonstrated rather than asserted.

## 6. Preprocessing filter throughput (brief § 7 "measured cost")

Measured 2026-09-08 with `cargo test -p do-pipeline --release --test preprocess_bench -- --nocapture`
(release profile; same hardware as above). Input: a 1024×1024 RGB8 raster of deterministic
noise over a gradient (`crates/do-pipeline/tests/preprocess_bench.rs`). Single run each; the
filters are single-threaded Rust on f32 planes.

| Filter            | Parameters                                        | Wall time    | Scaling                                         |
| ----------------- | ------------------------------------------------- | ------------ | ----------------------------------------------- |
| Bilateral denoise | σ_spatial 2.0 px, σ_range 0.1, luma + chroma      | **336 ms**   | O(pixels × window²); window = ⌈3σ⌉              |
| Non-local means   | strength 0.1, patch 5, search 11, luma only       | **1 648 ms** | O(pixels × search² × patch²); chroma doubles it |
| Unsharp mask      | amount 1.0, radius 1.5 px, threshold 0, luma only | **37 ms**    | O(pixels × radius) separable Gaussian           |

Consequence for the UI: non-local means on the 48-megapixel fixture would take ~80 s per
frame at these settings, so approximate previews should apply denoise to the reduced image
only and the exact preview must show indeterminate progress during preprocessing.

## 7. What is _not_ measured here

- **Release-profile timings.** §§ 1–5 are `dev` builds; only § 6 is release.
- **Queue rendering at 10 000 rows.** That is the frontend's measurement and lives in
  [`frontend.md`](frontend.md); § 1 measures the backend that feeds it.
- **macOS.** Not measured.
