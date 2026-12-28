# Baseline codec timings on the 48-megapixel fixture

These are **engine baselines measured with the bundled command-line tools**, not the app's
pipeline. They bound what the scheduler can expect per item and make later app-pipeline
measurements (`docs/dev/benchmarks.md`, once recorded) comparable. All numbers were measured on
2026-09-08 on the development machine; wall-clock, warm cache, best of the runs shown.

**Hardware / software of record:** Intel Core i7-10750H (6 cores / 12 threads, 2.6 GHz base),
32 GB RAM, NVMe SSD, Windows 11 Pro 26200. libvips 8.18.6 bundle, libavif 1.4.2 tools (aom
3.14.1), libjxl 0.12.0 tools, Jpegli commit `031a0077`, libheif 1.23.4 + x265 4.1.

Input: `fixtures/generated/large_8000x6000_q90.jpg` (8000×6000, 15 333 607 bytes, generated with
`python scripts/gen-fixtures.py --large`).

| Operation                             | Tool / settings                                                  | Wall time            | Output bytes | Notes                                                                               |
| ------------------------------------- | ---------------------------------------------------------------- | -------------------- | ------------ | ----------------------------------------------------------------------------------- |
| Decode + MozJPEG re-encode            | `vips copy … .jpg[Q=85,optimize_coding,trellis_quant,interlace]` | 5.11–5.47 s (3 runs) | 11 131 365   | libjpeg-62 in the bundle is MozJPEG; single encoder thread, libvips decode threaded |
| Decode + thumbnail 2000 px + JPEG q85 | `vips thumbnail … 2000`                                          | 0.31 s (3 runs)      | 416 170      | shrink-on-load used (intended reduced resolution)                                   |
| Decode + PNG write                    | `vips copy … .png[compression=1]`                                | 1.02 s               | 95 084 085   | fast deflate level; OxiPNG paths will be slower                                     |
| AVIF encode                           | `avifenc -q 60 -s 6 -j all`                                      | 5.63 s               | 7 215 155    | aom, all threads                                                                    |
| JPEG XL lossy                         | `cjxl -d 1 -e 5 --lossless_jpeg=0`                               | 6.34 s               | 10 372 600   | 12 threads reported; `-d` with JPEG input **requires** `--lossless_jpeg=0`          |
| JPEG XL reversible transcode          | `cjxl --lossless_jpeg=1 -e 5`                                    | 0.77 s               | 11 997 806   | 21.8 % smaller than the source JPEG on this image; not a guarantee                  |
| HEIC encode                           | `heif-enc -q 50` (x265 preset `slow`, 4:2:0, 8-bit)              | 24.1 s               | 11 062 754   | slowest path by far; `preset` is the dominant control                               |
| Jpegli encode                         | `cjpegli -d 1.0` from a PNG of the decoded source                | 3.24 s               | 13 556 879   | cjpegli reports 1 thread; PNG conversion excluded                                   |

Observations that shape scheduling (ADR 0009):

- Full-frame encoders (aom, x265, cjxl) already use all cores internally; running several such
  items concurrently gives little throughput and multiplies peak memory (~48 MP × 3 ch × up to
  4 bytes ≈ 0.6 GB per float working copy). The scheduler must count codec threads, not items.
- HEIC at `preset=slow` is ~5× slower than AVIF at speed 6 for a similar size; the UI should show
  the preset's cost and the progress bar should be indeterminate (x265 exposes no percentage
  through `heif-enc`).
- The reduced-resolution preview path (thumbnail) is ~17× faster than a full encode, which is
  why approximate previews are useful — and why they are labelled approximate.
