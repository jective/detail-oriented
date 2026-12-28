# The processing pipeline (`do-pipeline`)

Engine boundary called by `do-worker`. Entry points — `probe`, `inspect`, `validate`,
`export`, `preview`, `thumbnail` — are a fixed contract.

## Operation order

```text
decode
  → orientation   applied exactly once; EXIF Orientation rewritten to 1
  → crop          explicit rectangle, in oriented coordinates
  → denoise       bilateral or non-local means; off by default; masks apply
  → resize        named libvips kernels; optional linear light; premultiplied alpha
  → sharpen       unsharp mask; off by default; masks apply, rescaled to output size
  → colour        ICC action: preserve / assign / convert / strip / embed
  → metadata      policy filtering + structural rewrite (+ optional sidecar)
  → encode
  → verify        independent decoder; numeric compare at source precision
  → change summary + cache key
```

Implemented by `process_frame` (per frame) and `export` (orchestration). Rationale for the
order is in ADR 0005.

### Coordinate spaces

| Thing                     | Space                                      |
| ------------------------- | ------------------------------------------ |
| `ImageInfo::width/height` | **stored** — before orientation            |
| `GeometrySettings::crop`  | **oriented**, pre-resize                   |
| `MaskRegion::points`      | **oriented**, pre-crop                     |
| `ResizePlan` targets      | oriented, post-crop                        |
| `ResizePlan::crop_after`  | resampled coordinates (fill-and-crop only) |

The protection map is built at oriented/pre-crop size, cropped with the image, and
bilinearly rescaled before the sharpen stage, so one mask tracks the same pixels through
the whole pipeline.

## Modules

| Module       | Contents                                                                                           |
| ------------ | -------------------------------------------------------------------------------------------------- |
| `geometry`   | orientation permutation, exact crop, resize planning, density, print size, EXIF resolution mapping |
| `resample`   | libvips-backed resize; kernel name table; premultiplied-alpha handling                             |
| `preprocess` | bilateral, non-local means, unsharp mask; Y′CbCr plane split                                       |
| `masks`      | polygon rasterisation, feathering, blending, rescaling                                             |
| `validate`   | change summary, contract checks, lock conflicts, format capability tables                          |
| `cachekey`   | the BLAKE3 key and its identity check                                                              |
| `histogram`  | source-/display-referred histograms                                                                |
| `provider`   | codec adapter indirection (`CodecProvider`)                                                        |

## Density versus resampling

`effective_density` produces metadata only. There is no path from a density change to a
pixel count. The one place a density participates in resampling is
`ResizeMode::Physical { width, height, unit, ppi }`, where the user explicitly asks for a
physical size at a stated density.

`print_size` returns `None` when the density is unknown or unit-less (JFIF units = 0,
TIFF ResolutionUnit = 1): a ratio states an aspect, not a size, and this build will not
invent one.

Upscaling is refused unless `allow_upscale` is set, so a "print at 300 ppi" preset can
never imply added detail.

## Resampling kernels

| `ResampleKernel`       | libvips                  | note                                        |
| ---------------------- | ------------------------ | ------------------------------------------- |
| `Nearest`              | `resize kernel=nearest`  |                                             |
| `Box`                  | `shrink`                 | area averaging, **downscale only**          |
| `Bilinear`             | `resize kernel=linear`   |                                             |
| `CatmullRom`           | `resize kernel=cubic`    | libvips `cubic` is Catmull-Rom (B=0, C=0.5) |
| `MitchellNetravali`    | `resize kernel=mitchell` | B=C=1/3                                     |
| `Lanczos2`             | `resize kernel=lanczos2` |                                             |
| `Lanczos3`             | `resize kernel=lanczos3` | libvips default                             |
| `MagicKernelSharp2013` | `resize kernel=mks2013`  | libvips ≥ 8.16                              |
| `MagicKernelSharp2021` | `resize kernel=mks2021`  | libvips ≥ 8.16                              |

Resampling runs on `float` bands regardless of source precision and is written back at the
raster's own format. A kernel nickname libvips does not know is rejected by libvips, so
nothing is silently substituted. `Box` on an enlarging target returns
`UnsupportedByEngine` rather than falling back to another filter.

libvips rounds output sizes itself; `run_resize` retries with a nudged scale and trims the
surplus so the plan's target size is hit exactly (it never pads).

## Protection masks

⚠ Masks affect **denoise and sharpen only**. They do not alter the encoder's quantisation
model: a protected region is not a lower JPEG quantiser for those blocks, and this is not
region-of-interest coding. Codec ROI is a separate per-backend feature exposed only where
a tested mapping exists. `validate` emits a warning when masks are defined but no
preprocessing is enabled, saying exactly this.

Rasterisation: even-odd fill sampled at pixel centres → three box-blur passes of radius
`feather_px` (a separable approximation of a Gaussian) → multiplied by `strength` →
maximum where regions overlap. `invert` subtracts from the strongest strength in play.
Blending is `out = processed + (original − processed) · protection`, applied to every
channel so a partially protected pixel stays internally consistent.

## Preprocessing formulas

Filtering happens on `f32` samples normalised to 0..1 in the raster's own encoding.
Luma/chroma independence uses a BT.601 full-range Y′CbCr decomposition of the stored
values — a decorrelation basis, not a colour-managed conversion; it is exactly invertible
in f32 and consults no profile. Alpha is never filtered.

**Bilateral**, window radius `r = ceil(2·σ_spatial)`:

```
w(dx,dy) = exp(−(dx²+dy²)/(2σ_spatial²)) · exp(−Δv²/(2σ_range²))
out      = Σ w·v / Σ w
```

σ_spatial 0.5–10 px; σ_range 0.01–0.5 normalised. Cost O(w·h·r²) per plane.

**Non-local means**, search side `S`, patch side `P`:

```
d² = mean squared patch difference
w  = exp(−d²/h²),  h = strength
out = Σ w·v / Σ w, the centre joining with max(w) rather than 1.0
```

strength 0.01–0.5; patch odd 3–9; search odd 7–35. Cost O(w·h·S²·P²) — at (35, 9) that is
about 99 000 multiply-adds per sample per plane. Parallelised across rows with rayon; it is
genuinely slow and the UI must say so.

**Unsharp mask**:

```
blur = Gaussian(σ = radius)      separable, kernel radius 3σ
diff = in − blur
out  = in + amount·diff   where |diff| > threshold, else in
```

amount 0–5 (1.0 = 100 %); radius 0.1–50 px; threshold 0–1 normalised.

Out-of-range values are **rejected**, never clamped.

## Cache key

BLAKE3 over a canonical JSON document (`CACHE_KEY_VERSION` = 1):

1. BLAKE3 digest of the whole source file
2. the serialised `ExportSettings`
3. the protection masks and the selected frame index
4. every engine that will run, with its **runtime-reported** version, sorted
5. the digests of every ICC profile involved (source, destination, linear twin, embedded),
   sorted

Engine order and profile order do not matter; every value does. Upgrading libvips or
re-registering different bytes under the same profile handle invalidates the cache instead
of reusing a stale artifact.

`cachekey::verify_identity(existing_key, inputs)` recomputes and compares — this is the
identity check that must pass **before** a cached exact-preview artifact is reused by an
export.

## Preview exactness

**Exact** means, precisely:

1. the full image is processed with the export settings,
2. it is encoded with the export encoder and parameters,
3. metadata muxing completes,
4. **that artifact is decoded again**, and
5. the tiles shown come from that decode.

The byte count is `ByteCount::Exact` and is the size of the complete artifact.

**Approximate** means a reduced-resolution and/or crop-only encode, used for responsive
exploration. It is labelled `Approximate`, its byte count is `ByteCount::Estimate` with a
basis note, and no `encoded_artifact` handle is returned — an approximate artifact is
never offered to export for reuse. A separately encoded crop is **not** a crop of a
full-image encode and its size is never extrapolated.

Three display buffers accompany every preview, all produced by the single display pipeline
(`do_color::to_display_srgb8`) so differences between them are real:

- `output_display` — the decoded output,
- `reference_display` — the processed pre-encode reference (compression-only comparison),
- `original_display` — the original at the common geometry (total-change comparison).

Artifact handles are scratch-relative paths with forward slashes, matching
`do-worker`'s `artifact_for_handle`.

Scheduling — debounce, monotonic `request_id`, stale-result suppression, bounded caches —
is the caller's; `PreviewResult` echoes `request_id` so a stale result is identifiable.

## Multi-frame and multi-page

Never silently flattened, never "the first frame".

- `PreserveAll` — every frame is decoded and handed to the encoder as a sequence. A
  destination that cannot hold them **fails preflight** with a suggestion.
- `SelectIndex` — an explicit index; out-of-range is an error; the change summary records
  that the other frames were discarded.
- `SeparateFiles` — one artifact per frame; index 0 is `artifact`, the rest are in
  `ExportOutput::extra` as `(index, path)`.

## Verification

`verify_output` asks the provider for a decoder that is **not** the encoding engine. With
one, and under a sample-preserving contract, it compares `compare_exact` at source
precision and the export **fails** if any sample differs. Under other contracts it reports
`Reopened`. With no independent decoder available it reports `NotVerified` naming that
reason rather than claiming an independent check.

## Codec provider

`do-codecs` owns the adapters. The pipeline reaches them through
`provider::CodecProvider`; `provider::resolve(native_dir, limits)` returns the
process-wide provider installed by `provider::install`, or builds a `DoCodecsProvider`
over the invocation's native bundle. `Env::native_dir` is the **`bin/` directory** of the
native bundle, matching `do_codecs::CodecContext::native_bin_dir`.

Tests install named `Fake*` adapters (confined to `#[cfg(test)]`) so the pipeline's own
guarantees are provable without a codec registry.
