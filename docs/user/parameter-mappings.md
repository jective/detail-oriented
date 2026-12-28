# Codec parameter mappings

Every setting the application exposes maps to a real field or flag of a real library. This
page is the audit trail: one table per codec, giving the setting key as it appears in
`do_types::params`, the exact engine field or command-line flag it becomes, its units,
default, range, practical effect, and how it interacts with the other settings.

Nothing here is aspirational. A setting that this build cannot honour is not listed as a
setting — it appears in [`capability-matrix.md`](capability-matrix.md) as `not_in_engine`
or `gated`, with the constraint named.

Conventions:

- **Range** is the range the engine itself accepts; the app rejects anything outside it
  with `ParameterOutOfRange` rather than clamping silently.
- **Interactions** lists the settings that override, disable or constrain this one.
- Where an engine is a helper process, the flag is the literal argument passed by
  `do_codecs::helper::run` in an argument array — never a shell string.

---

## JPEG — MozJPEG engine (`EncodeParams::Jpeg`, `engine = mozjpeg`)

In-process through `mozjpeg-sys`; the adapter is `crates/do-codecs/src/ffi_mozjpeg.rs`.
Order matters: MozJPEG's `jpeg_set_defaults` overwrites the extension parameters, so the
adapter sets them afterwards (see ADR 0004).

| Setting                       | Engine field / call                                                                                                                                   | Units                 | Default                    | Range                 | Effect                                                                                             | Interactions                                                                                                                      |
| ----------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------- | -------------------------- | --------------------- | -------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------- |
| `quality.quality.value`       | `jpeg_set_quality(q, force_baseline = FALSE)`                                                                                                         | libjpeg quality scale | 85                         | 1–100                 | Scales the base quantisation table. Higher = larger file, less loss. **100 is not lossless.**      | Ignored for the luma/chroma tables when `luma_quality`/`chroma_quality` are set; unused entirely on the `lossless_transform` path |
| `quality.distance`            | —                                                                                                                                                     | —                     | —                          | —                     | Jpegli only                                                                                        | Rejected with `IncompatibleParameters` for MozJPEG                                                                                |
| `chroma`                      | `comp_info[0].h_samp_factor` / `v_samp_factor` (4:4:4 = 1×1, 4:2:2 = 2×1, 4:2:0 = 2×2, 4:4:0 = 1×2)                                                   | sampling factors      | 4:2:0                      | the four listed modes | Chroma resolution. 4:2:0 halves both chroma axes                                                   | Ignored (and noted) when the output is monochrome                                                                                 |
| `grayscale`                   | `jpeg_set_colorspace(JCS_GRAYSCALE)`                                                                                                                  | boolean               | false                      | —                     | Discards colour; output has one component                                                          | Forces `chroma` to be ignored                                                                                                     |
| `scan_script`                 | `baseline`: `scan_info = NULL`; `simple_progressive`: `jpeg_simple_progression()`; `mozjpeg_optimized_scans`: that plus `JBOOLEAN_OPTIMIZE_SCANS = 1` | enum                  | optimised scans            | 3 values              | Progressive files decode in passes and are usually smaller; the optimised search costs encode time | `optimize_coding` is independent                                                                                                  |
| `optimize_coding`             | `cinfo.optimize_coding`                                                                                                                               | boolean               | true                       | —                     | Builds Huffman tables from the real statistics instead of the standard ones. Always lossless       | Required in practice by progressive scripts                                                                                       |
| `mozjpeg.trellis`             | `JBOOLEAN_TRELLIS_QUANT`                                                                                                                              | boolean               | true                       | —                     | Rate–distortion optimised AC coefficient quantisation                                              | —                                                                                                                                 |
| `mozjpeg.trellis_dc`          | `JBOOLEAN_TRELLIS_QUANT_DC`                                                                                                                           | boolean               | true                       | —                     | The same for DC coefficients                                                                       | Ignored when `trellis` is off                                                                                                     |
| `mozjpeg.trellis_eob_opt`     | `JBOOLEAN_TRELLIS_EOB_OPT`                                                                                                                            | boolean               | true                       | —                     | Optimises end-of-block positions                                                                   | Ignored when `trellis` is off                                                                                                     |
| `mozjpeg.overshoot_deringing` | `JBOOLEAN_OVERSHOOT_DERINGING`                                                                                                                        | boolean               | true                       | —                     | Reduces ringing next to hard edges (text, logos)                                                   | —                                                                                                                                 |
| `mozjpeg.quant_table`         | `jpeg_c_set_int_param(JINT_BASE_QUANT_TBL_IDX, 0..8)`                                                                                                 | table index           | 3 (ImageMagick / Robidoux) | 0–8                   | Chooses the base quantisation table the quality scale is applied to                                | Must be set **after** `jpeg_set_defaults`; ignored when both per-component qualities are set                                      |
| `mozjpeg.luma_quality`        | `jpeg_add_quant_table(0, base, jpeg_quality_scaling(q), FALSE)`                                                                                       | libjpeg quality scale | unset                      | 1–100                 | Separate quality for the luma table                                                                | When either per-component quality is set, `quality` no longer drives that table                                                   |
| `mozjpeg.chroma_quality`      | `jpeg_add_quant_table(1, base, jpeg_quality_scaling(q), FALSE)`                                                                                       | libjpeg quality scale | unset                      | 1–100                 | Separate quality for the chroma table                                                              | As above                                                                                                                          |
| `mozjpeg.smoothing`           | `cinfo.smoothing_factor`                                                                                                                              | percent               | 0                          | 0–100                 | Pre-smooths the input; hides dithering noise at the cost of detail                                 | —                                                                                                                                 |
| `mozjpeg.restart_interval`    | `cinfo.restart_in_rows`                                                                                                                               | MCU rows              | 0 (none)                   | 0–65535               | Inserts restart markers, which bound the damage from a corrupted stream and cost a few bytes       | —                                                                                                                                 |
| `mozjpeg.dc_scan_opt_mode`    | `jpeg_c_set_int_param(JINT_DC_SCAN_OPT_MODE, 0..2)`                                                                                                   | mode                  | 1                          | 0–2                   | How the DC scans are split in a progressive script                                                 | Only meaningful with a progressive `scan_script`; set after `jpeg_set_defaults`                                                   |

### JPEG lossless transforms (`lossless_transform`)

These re-order existing coefficients — no pixel is re-quantised — through MozJPEG's
`jpegtran` API (`jtransform_request_workspace` / `jtransform_adjust_parameters` /
`jtransform_execute_transform`). They **require** the original JPEG bytes.

| Setting                                     | Engine field                                                                        | Effect                                                            | Interactions                                                                                                                                  |
| ------------------------------------------- | ----------------------------------------------------------------------------------- | ----------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| `optimize_coding`                           | `dstinfo.optimize_coding`                                                           | Rebuilds Huffman tables. Always lossless                          | —                                                                                                                                             |
| `progressive`                               | `jpeg_simple_progression(dstinfo)`                                                  | Converts to a progressive scan script                             | When false, the output keeps the source's own progressive-ness (libjpeg's transform API cannot copy a scan script verbatim)                   |
| `rotate` (0/90/180/270), `flip_h`, `flip_v` | `JXFORM_ROT_90/180/270`, `JXFORM_FLIP_H/V`, `JXFORM_TRANSPOSE`, `JXFORM_TRANSVERSE` | Rotation/flip of the coefficient blocks                           | Exact only when the affected dimension is a whole number of MCUs; the report says so per file. A rotation combined with two flips is rejected |
| `trim`                                      | `jpeg_transform_info.trim`                                                          | Drops the partial edge MCUs instead of keeping unrotatable blocks | Discards up to MCU−1 pixels of real image content, and is reported as such                                                                    |
| `crop`                                      | `jpeg_transform_info.crop*`                                                         | Crop snapped to the MCU grid                                      | Offsets snap down, sizes snap up; content outside is discarded                                                                                |
| `strip_markers`                             | `jcopy_markers_setup(JCOPYOPT_NONE)` and the copy step skipped                      | Drops COM/APPn segments                                           | The metadata policy still governs EXIF/ICC separately                                                                                         |

MCU size is `max_h_samp_factor × 8` by `max_v_samp_factor × 8` — 16×16 for 4:2:0, 16×8 for
4:2:2, 8×8 for 4:4:4. Whether a transform is exact comes from the engine's own
`jtransform_perfect_transform`, not from a re-implementation of its rule.

---

## WebP (`EncodeParams::Webp`) — libwebp, in-process

Adapter: `crates/do-codecs/src/ffi_webp.rs`. Every field below is a real `WebPConfig`
member, validated once by `WebPValidateConfig`.

| Setting                   | Engine field                                      | Units             | Default | Range    | Effect                                                                                   | Interactions                                                                                |
| ------------------------- | ------------------------------------------------- | ----------------- | ------- | -------- | ---------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| `lossless`                | `WebPConfig.lossless`                             | boolean           | false   | —        | Selects the VP8L lossless coder                                                          | Disables `sharp_yuv`; makes `quality` an effort/ratio trade-off rather than a fidelity dial |
| `quality`                 | `WebPConfig.quality`                              | 0–100             | 80      | 0–100    | Lossy: fidelity. Lossless: compression effort                                            | **100 is not lossless** in lossy mode                                                       |
| `method`                  | `WebPConfig.method`                               | 0–6               | 4       | 0–6      | Encode effort; higher is slower and smaller                                              | —                                                                                           |
| `preset`                  | `WebPConfigInitInternal(preset, …)`               | enum              | default | 6 values | Presets `sns_strength`, `filter_strength`, `filter_sharpness` for a content type         | Explicit values set afterwards win                                                          |
| `lossless_preset`         | `WebPConfigLosslessPreset(level)`                 | 0–9               | unset   | 0–9      | Sets method + quality together for lossless                                              | Applied before the explicit `method`/`quality`, which then override it                      |
| `near_lossless`           | `WebPConfig.near_lossless`                        | 0–100 (100 = off) | 100     | 0–100    | Pre-processes pixels so VP8L compresses better. **Below 100 the result is not lossless** | Lossless mode only                                                                          |
| `exact`                   | `WebPConfig.exact`                                | boolean           | false   | —        | Preserves the RGB values under fully transparent pixels                                  | **Required** for a sample-lossless claim; without it hidden colour may change               |
| `sharp_yuv`               | `WebPConfig.use_sharp_yuv`                        | boolean           | false   | —        | Slower, more accurate RGB→YUV conversion                                                 | Lossy only                                                                                  |
| `sns_strength`            | `WebPConfig.sns_strength`                         | 0–100             | 50      | 0–100    | Spatial noise shaping: moves bits toward visually sensitive areas                        | Lossy only                                                                                  |
| `filter_strength`         | `WebPConfig.filter_strength`                      | 0–100             | 60      | 0–100    | Deblocking filter strength                                                               | 0 disables the filter                                                                       |
| `filter_sharpness`        | `WebPConfig.filter_sharpness`                     | 0–7               | 0       | 0–7      | Filter sharpness; 0 is sharpest                                                          | Ignored when `filter_strength` is 0                                                         |
| `strong_filter`           | `WebPConfig.filter_type` (1 = strong, 0 = simple) | boolean           | true    | —        | Which in-loop filter is used                                                             | Ignored when `filter_strength` is 0                                                         |
| `autofilter`              | `WebPConfig.autofilter`                           | boolean           | false   | —        | Adjusts filter strength per segment automatically                                        | Overrides `filter_strength`                                                                 |
| `alpha_compression`       | `WebPConfig.alpha_compression`                    | 0/1               | 1       | 0/1      | Compresses the alpha plane losslessly                                                    | Only when alpha is present                                                                  |
| `alpha_filtering`         | `WebPConfig.alpha_filtering`                      | 0–2               | 1       | 0–2      | none / fast / best predictive filtering of alpha                                         | Only when alpha is present                                                                  |
| `alpha_quality`           | `WebPConfig.alpha_quality`                        | 0–100             | 100     | 0–100    | **Below 100 the alpha channel itself is lossy**                                          | Only when alpha is present                                                                  |
| `passes`                  | `WebPConfig.pass`                                 | iterations        | 1       | 1–10     | Entropy-analysis passes; also the iteration budget for `target_size`                     | —                                                                                           |
| `segments`                | `WebPConfig.segments`                             | 1–4               | 4       | 1–4      | Number of segments the image is partitioned into                                         | Lossy only                                                                                  |
| `target_size`             | `WebPConfig.target_size`                          | bytes (0 = off)   | 0       | 0–2³¹    | Iterates toward a byte budget                                                            | Overrides `quality`; uses `passes` iterations                                               |
| `anim_kmin` / `anim_kmax` | `WebPAnimEncoderOptions.kmin` / `kmax`            | frames            | 0       | ≥0       | Minimum/maximum distance between keyframes                                               | Animations only                                                                             |
| `anim_allow_mixed`        | `WebPAnimEncoderOptions.allow_mixed`              | boolean           | false   | —        | Lets individual frames choose lossy or lossless                                          | Animations only; incompatible with a whole-file lossless claim                              |
| `anim_minimize_size`      | `WebPAnimEncoderOptions.minimize_size`            | boolean           | false   | —        | Slower search for the smallest animation                                                 | Animations only                                                                             |

Format limits: 8-bit RGB(A) only, maximum 16383 × 16383 px, lossy WebP is always 4:2:0
(so no subsampling selector is offered).

---

## JPEG XL (`EncodeParams::Jxl`) — libjxl, in-process

Adapter: `crates/do-codecs/src/ffi_jxl.rs`.

| Setting                    | Engine field / call                                                                                                                                                              | Units                | Default            | Range                              | Effect                                                    | Interactions                                                                                               |
| -------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------- | ------------------ | ---------------------------------- | --------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `mode`                     | `var_dct`: default; `lossless`: `JXL_ENC_FRAME_SETTING_MODULAR = 1` with distance 0; `modular_lossy`: modular with distance > 0; `jpeg_reconstruction`: `JxlEncoderAddJPEGFrame` | enum                 | VarDCT             | 4 values                           | Chooses the coding tool set                               | `jpeg_reconstruction` requires a JPEG source and, in this build, runs through the `cjxl` helper (ADR 0004) |
| `distance`                 | `JxlEncoderSetFrameDistance`                                                                                                                                                     | Butteraugli distance | 1.0                | 0.0–25.0                           | Target perceptual error; lower is better and larger       | Ignored in `lossless` and `jpeg_reconstruction` modes                                                      |
| `effort`                   | `JXL_ENC_FRAME_SETTING_EFFORT`                                                                                                                                                   | 1–10                 | 7                  | 1–10                               | Encode search effort                                      | 10 requires `JxlEncoderAllowExpertOptions`                                                                 |
| `decoding_speed`           | `JXL_ENC_FRAME_SETTING_DECODING_SPEED`                                                                                                                                           | tier 0–4             | 0                  | 0–4                                | Trades compression for decode speed                       | —                                                                                                          |
| `progressive`              | `JXL_ENC_FRAME_SETTING_PROGRESSIVE_AC` / `_QPROGRESSIVE_AC` / `_PROGRESSIVE_DC`                                                                                                  | boolean              | false              | —                                  | Emits a progressively decodable codestream                | —                                                                                                          |
| `alpha_distance`           | `JxlEncoderSetExtraChannelDistance(0, d)`                                                                                                                                        | Butteraugli distance | same as `distance` | 0.0–25.0                           | Separate quality for the alpha channel                    | Only when alpha is present                                                                                 |
| `alpha_premultiplied`      | `JxlExtraChannelInfo.alpha_premultiplied`                                                                                                                                        | boolean              | false              | —                                  | Declares associated alpha                                 | Changes the meaning of the samples, not just a tag                                                         |
| `keep_original_colorspace` | `JxlEncoderSetColorEncoding` with the source encoding instead of XYB                                                                                                             | boolean              | false              | —                                  | Skips the XYB transform                                   | Implied by lossless                                                                                        |
| `container`                | `JxlEncoderUseContainer`                                                                                                                                                         | boolean              | false              | —                                  | Wraps the codestream in the ISOBMFF container             | Forced on when reconstruction data or boxes are stored                                                     |
| `store_jpeg_metadata`      | `JxlEncoderStoreJPEGMetadata`                                                                                                                                                    | boolean              | true               | —                                  | Stores the `jbrd` box that makes the JPEG reconstructible | `jpeg_reconstruction` mode only                                                                            |
| `photon_noise_iso`         | `JXL_ENC_FRAME_SETTING_PHOTON_NOISE`                                                                                                                                             | ISO                  | 0 (off)            | ≥0                                 | Synthesises film-grain-like noise at decode time          | Lossy modes only                                                                                           |
| `bit_depth`                | `JxlBasicInfo.bits_per_sample`                                                                                                                                                   | bits                 | source             | 8/16 (float 16/32 where supported) | Output sample precision                                   | A reduction is a real precision loss and is recorded                                                       |

---

## JPEG — Jpegli engine (`EncodeParams::Jpeg`, `engine = jpegli`)

A managed helper process: `native/win-x64/bin/cjpegli.exe`, built from google/jpegli at the
commit `third_party/native-manifest.json` pins. Adapter:
`crates/do-codecs/src/encode_jpeg.rs` (`JpegliEncoder`).

Two facts about the binary shape everything below, and both are measured rather than
assumed:

- **`cjpegli` reads PPM/PNM/PFM/PAM/PGX/PNG/APNG only** — no JPEG, no TIFF. The adapter
  therefore writes the samples to a scratch PNG and passes that as the input.
- **`cjpegli` has no `--version` flag** and no `--num_threads`. Its identity in the
  capability registry is the pinned commit, labelled as a build pin.

| Setting                        | Helper flag                                | Units                | Default        | Range     | Effect                                                       | Interactions                                                                                                                                              |
| ------------------------------ | ------------------------------------------ | -------------------- | -------------- | --------- | ------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `quality.quality.value`        | `-q <n>`                                   | libjpeg-like 1–100   | 85             | 1–100     | Quality target. **100 is not lossless**                      | Mutually exclusive with `quality.distance`                                                                                                                |
| `quality.distance`             | `-d <x>`                                   | Butteraugli distance | 1.0            | 0.01–25.0 | Perceptual error target; lower is better and larger          | Mutually exclusive with `quality.quality`; rejected by MozJPEG                                                                                            |
| `chroma`                       | `--chroma_subsampling=444\|422\|420\|440`  | sampling             | 4:2:0          | 4 modes   | Chroma resolution                                            | Not passed at all for a monochrome image, and that is noted                                                                                               |
| `scan_script`                  | `-p 0` / `-p 1` / `-p 2`                   | progressive level    | 2              | 0–2       | 0 = sequential, 1 and 2 = progressive with more scans        | `MozjpegOptimizedScans` has no counterpart: it becomes `-p 2` and the note says so                                                                        |
| `optimize_coding` = `false`    | `--fixed_code`                             | boolean              | true (no flag) | —         | Skips Huffman optimisation: faster, larger                   | `cjpegli` accepts `--fixed_code` **only with `-p 0`**; any other level is refused with `IncompatibleParameters`                                           |
| `jpegli.fixed_code`            | `--fixed_code`                             | boolean              | false          | —         | The same flag, requested directly                            | As above                                                                                                                                                  |
| `jpegli.adaptive_quantization` | `--noadaptive_quantization` when **false** | boolean              | true           | —         | Varies quantisation with local content (on by default)       | Inverted mapping: the flag turns the feature _off_                                                                                                        |
| `jpegli.std_quant`             | `--std_quant`                              | boolean              | false          | —         | Uses the classic quantisation tables instead of Jpegli's own | —                                                                                                                                                         |
| `jpegli.xyb`                   | `--xyb`                                    | boolean              | false          | —         | Encodes in XYB rather than YCbCr                             | `cjpegli` writes its own XYB ICC profile, replacing the source profile; a viewer that ignores ICC shows wrong colours. **Pair it with 4:4:4** — see below |
| `grayscale`                    | the scratch PNG is written as greyscale    | boolean              | false          | —         | One-component output                                         | Makes `chroma` inapplicable                                                                                                                               |

Every MozJPEG-only field (`mozjpeg.*`, `lossless_transform`) is **rejected** with
`IncompatibleParameters` naming the field rather than silently ignored, and the same is
true of `quality.distance` on the MozJPEG side.

### `--xyb` and chroma subsampling interact badly, and the encoder says so

XYB's three channels are not luma and chroma, so subsampling them costs far more than
subsampling Cb/Cr does. Measured on `fixtures/generated/photo_synthetic_1024x768.png` at
quality 90, decoded with `djpegli` and converted through the embedded profile (mean
absolute difference from the source, in 8-bit levels):

| Encode            | mean \|error\| |
| ----------------- | -------------- |
| no `--xyb`, 4:4:4 | 2.47           |
| `--xyb`, 4:4:4    | 2.43           |
| `--xyb`, 4:2:0    | 5.77           |

So XYB at 4:4:4 is a free win and XYB at 4:2:0 is more than twice the error. The adapter
emits a `LOSSY INTERACTION` note whenever `--xyb` is combined with subsampled chroma; the
test `encode_jpeg::tests::xyb_output_round_trips_through_djpegli_and_its_own_icc_profile`
re-measures all three numbers on every run.

---

## PNG (`EncodeParams::Png`) — OxiPNG, with libimagequant for the optional palette path

Adapter: `crates/do-codecs/src/encode_png.rs`. Lossless unless `palette` is switched on,
which is the one lossy control and is always labelled as such.

| Setting                          | Engine field                                           | Units           | Default    | Range                                                                    | Effect                                                     | Interactions                                                                    |
| -------------------------------- | ------------------------------------------------------ | --------------- | ---------- | ------------------------------------------------------------------------ | ---------------------------------------------------------- | ------------------------------------------------------------------------------- |
| `level`                          | `oxipng::Options::from_preset(level)`                  | preset 0–6      | 3          | 0–6                                                                      | How hard OxiPNG searches. Always lossless                  | Explicit `filters`/`deflate` override the preset                                |
| `filters`                        | `oxipng::Options::filter` (`RowFilter` set)            | filter set      | preset     | none, sub, up, average, paeth, min_sum, entropy, bigrams, big_ent, brute | Which per-row predictors are tried before deflate          | An empty set falls back to the level preset                                     |
| `deflate`                        | `oxipng::Deflaters::Libdeflater` / `Zopfli`            | backend         | libdeflate | 2 values                                                                 | Which deflate implementation compresses `IDAT`             | Zopfli ignores the libdeflate level and is far slower                           |
| `deflate.compression`            | `Deflaters::Libdeflater { compression }`               | level 1–12      | 11         | 1–12                                                                     | libdeflate effort                                          | Ignored under Zopfli                                                            |
| `deflate.iterations`             | `Deflaters::Zopfli { iterations }`                     | iterations      | 15         | 1–255                                                                    | Zopfli search iterations — the best ratio available        | Ignored under libdeflate                                                        |
| `interlace`                      | `oxipng::Options::interlace` / `png::Info::interlaced` | boolean         | false      | —                                                                        | Adam7 interlacing                                          | Usually **increases** the file size                                             |
| `reduce_representation`          | OxiPNG colour-type and bit-depth reduction flags       | boolean         | true       | —                                                                        | Stores the same samples in a narrower colour type or depth | Never lossy: only representations that hold every sample exactly are considered |
| `transparent_pixels`             | OxiPNG transparent-pixel optimisation flag             | policy          | preserve   | preserve, allow_alter                                                    | Whether RGB under alpha 0 may be rewritten                 | `allow_alter` forfeits the sample-lossless guarantee, and is reported           |
| `strip_safe_chunks`              | `oxipng::Options::strip`                               | boolean         | false      | —                                                                        | Removes safe-to-copy ancillary chunks                      | The metadata policy governs EXIF/ICC/text separately                            |
| `bit_depth`                      | `png::BitDepth`                                        | bits            | source     | 8, 16                                                                    | Forces the stored precision                                | 16 → 8 is a real precision loss and is recorded as lossy                        |
| `palette`                        | `imagequant::Attributes` + `PLTE`/`tRNS`               | boolean         | false      | —                                                                        | **Lossy.** Indexed PNG with at most 256 colours            | Disables every lossless claim; never applied implicitly                         |
| `palette.max_colors`             | `Attributes::set_max_colors`                           | colours         | 256        | 2–256                                                                    | Palette-size ceiling                                       | Requires `palette`                                                              |
| `palette.quality_min`            | `Attributes::set_quality(min, max)`                    | 0–100           | 0          | 0–100                                                                    | Floor below which quantisation is refused outright         | The quantiser fails rather than returning a worse result                        |
| `palette.quality_max`            | `Attributes::set_quality(min, max)`                    | 0–100           | 100        | 0–100                                                                    | Target quality; lower permits a smaller palette            | Must be ≥ `quality_min`                                                         |
| `palette.speed`                  | `Attributes::set_speed`                                | 1–10 (1 = best) | 4          | 1–10                                                                     | Quantisation time against palette quality                  | —                                                                               |
| `palette.dithering`              | `QuantizationResult::set_dithering_level`              | 0.0–1.0         | 1.0        | 0.0–1.0                                                                  | Error-diffusion strength                                   | Requires `palette`                                                              |
| `palette.posterize_bits`         | `Attributes::set_min_posterization`                    | bits (0 = off)  | 0          | 0–4                                                                      | Rounds output components to fewer bits                     | —                                                                               |
| `palette.last_index_transparent` | `Attributes::set_last_index_transparent`               | boolean         | false      | —                                                                        | Puts the transparent entry last in the palette             | Requires `palette`                                                              |

---

## APNG (`EncodeParams::Apng`) — the `png` crate

Adapter: `crates/do-codecs/src/encode_png.rs` (`ApngEncoder`). **OxiPNG is not applied to
an APNG stream** — its optimiser does not preserve `acTL`/`fcTL`/`fdAT` — so the PNG
optimisation settings that only OxiPNG could honour are rejected rather than ignored.

| Setting                       | Engine field                                      | Units               | Default | Effect                                            | Interactions                                                                                                                                           |
| ----------------------------- | ------------------------------------------------- | ------------------- | ------- | ------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `loop_count`                  | `acTL num_plays` via `png::Encoder::set_animated` | plays (0 = forever) | 0       | How many times the animation plays                | —                                                                                                                                                      |
| `separate_default_image`      | `png::Encoder::set_sep_def_img`                   | boolean             | false   | The `IDAT` image is a still outside the animation | Consumes the first supplied frame as that still                                                                                                        |
| `png.filters`, `png.deflate…` | `png::Encoder::set_filter` / `set_compression`    | see PNG above       | —       | Filter and deflate settings used for every frame  | `level`, `reduce_representation`, `strip_safe_chunks` and `palette` are refused with the named constraint                                              |
| per-frame timing              | `fcTL delay_num` / `delay_den`                    | exact rational      | source  | Frame duration                                    | Written as an exact rational, so 40 ms round-trips as 1/25 s; a frame with no timing is written as the specification's zero delay and that is reported |
| per-frame disposal / blend    | `fcTL dispose_op` / `blend_op`                    | enum                | source  | APNG composition                                  | Carried through unchanged from the decoded sequence                                                                                                    |

---

## AVIF (`EncodeParams::Avif`) — the bundled `avifenc` helper (aom encoder)

Adapter: `crates/do-codecs/src/encode_avif.rs`. A managed process driven with an argument
array; `avifenc --version` reports `1.4.2 (dav1d [dec]:1.5.3-0-gb546257, aom [enc]:3.14.1)`
in this bundle.

| Setting          | Helper flag        | Units              | Default | Range              | Effect                                          | Interactions                                                                     |
| ---------------- | ------------------ | ------------------ | ------- | ------------------ | ----------------------------------------------- | -------------------------------------------------------------------------------- |
| `lossless`       | `--lossless`       | boolean            | false   | —                  | No quantisation at all                          | Forces 4:4:4, the identity matrix and full range; only _verified_ exact at 8-bit |
| `quality`        | `-q` / `--qcolor`  | 0–100              | 60      | 0–100              | Colour-plane quality. **100 is not lossless**   | Ignored when `lossless`                                                          |
| `alpha_quality`  | `--qalpha`         | 0–100              | 100     | 0–100              | Alpha-plane quality                             | Only with alpha; ignored when `lossless`                                         |
| `speed`          | `-s`               | 0–10 (0 = slowest) | 6       | 0–10               | Encode time against compression                 | —                                                                                |
| `bit_depth`      | `-d`               | bits               | 8       | 8, 10, 12          | Stored sample precision                         | Lossless is only verified exact at 8-bit                                         |
| `chroma`         | `-y` / `--yuv`     | sampling           | 4:2:0   | 444, 422, 420, 400 | Chroma resolution                               | `lossless` requires 4:4:4; `yuv400` discards colour entirely                     |
| `range`          | `--range`          | range              | full    | full, limited      | Full or studio range                            | `lossless` requires full                                                         |
| `sharp_yuv`      | `--sharpyuv`       | boolean            | false   | —                  | More accurate chroma downsampling               | Only meaningful with subsampled chroma                                           |
| `tile_rows_log2` | `--tilerowslog2`   | log2 count         | 0       | 0–6                | Tiles for parallel decode, at a small size cost | Ignored when `autotiling`                                                        |
| `tile_cols_log2` | `--tilecolslog2`   | log2 count         | 0       | 0–6                | As above, horizontally                          | Ignored when `autotiling`                                                        |
| `autotiling`     | `--autotiling`     | boolean            | false   | —                  | libavif chooses the tile layout                 | Overrides the explicit tile counts, and that is reported                         |
| `jobs`           | `-j`               | threads (0 = all)  | 0       | 0–256              | Threads aom may use                             | —                                                                                |
| `cicp`           | `--cicp P/T/M`     | code points        | source  | —                  | Explicit primaries / transfer / matrix          | Overrides the values derived from the source ICC or CICP                         |
| `aom_tune`       | `-a tune=<metric>` | metric             | unset   | ssim, psnr         | Which metric aom optimises for                  | —                                                                                |

---

## TIFF (`EncodeParams::Tiff`) — libvips `tiffsave` (libtiff)

Adapter: `crates/do-codecs/src/encode_tiff.rs`. Every name below is a real
`tiffsave_buffer` argument in this bundle; libvips rejects an unknown property name, so a
typo is an error rather than a silently dropped setting.

| Setting               | `tiffsave` option                     | Units     | Default      | Range                                                     | Effect                                       | Interactions                                                                                                                                                                             |
| --------------------- | ------------------------------------- | --------- | ------------ | --------------------------------------------------------- | -------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `compression`         | `compression=<scheme>`                | scheme    | `lzw`        | none, lzw, deflate, packbits, zstd, jpeg, webp, ccittfax4 | Which compressor libtiff uses                | `jpeg` and `webp` are **lossy**; `ccittfax4` needs 1-bit samples; `predictor` applies to lzw/deflate/zstd only                                                                           |
| `predictor`           | `predictor=<none\|horizontal\|float>` | predictor | horizontal   | 3 values                                                  | Differencing before compression              | `float` is for float samples and `horizontal` for integer ones; **must be `none` when `bit_depth` is 1, 2 or 4**                                                                         |
| `quality`             | `Q=<n>`                               | 1–100     | 90           | 1–100                                                     | Quality of the lossy compressor              | Passed **only** for `jpeg` and `webp`; for every other scheme a note records that it was not passed                                                                                      |
| `level`               | `level=<n>`                           | level     | 0            | deflate 1–9 (default 6), zstd 1–22 (default 9)            | Effort of the lossless compressor            | A non-zero level with any other scheme is **refused**, not ignored                                                                                                                       |
| `tiled`               | `tile=true`                           | boolean   | false        | —                                                         | Tiles instead of strips                      | Required by `pyramid`                                                                                                                                                                    |
| `tile_size`           | `tile-width` **and** `tile-height`    | px        | 256          | 16–32768, multiple of 16                                  | Tile dimensions                              | libtiff refuses non-multiples of 16 mid-write, so they are rejected up front                                                                                                             |
| `pyramid`             | `pyramid=true`                        | boolean   | false        | —                                                         | Reduced-resolution levels for fast zooming   | Requires `tiled`; cannot be combined with a multi-page save, because both write extra IFDs                                                                                               |
| `bigtiff`             | `bigtiff=true`                        | boolean   | false        | —                                                         | 64-bit offsets                               | Required above 4 GB                                                                                                                                                                      |
| `bit_depth` 1/2/4/8   | `bitdepth=<n>`                        | bits      | source       | 1, 2, 4, 8                                                | Sub-byte or 8-bit storage                    | 1/2/4 need a **single-band 8-bit greyscale** image — libvips otherwise prints `can only set bitdepth for 1-band uchar … disabling bitdepth` and writes 8 bits, so the request is refused |
| `bit_depth` 16        | _not an option_                       | bits      | source       | 16                                                        | 16-bit output                                | Means "save a `ushort` image", so it requires 16-bit samples; 8-bit input is **not** widened and called 16-bit                                                                           |
| `premultiplied_alpha` | `premultiply=true`                    | boolean   | false        | —                                                         | Writes associated alpha (`ExtraSamples = 1`) | Changes the sample values, not only the tag, and is reported as a change                                                                                                                 |
| `pages`               | `page-height=<h>`                     | policy    | preserve_all | preserve_all, select_index, separate_files                | Multi-page output as one IFD per page        | `select_index` / `separate_files` require the page to be chosen before the encoder runs; a multi-page raster with either is refused                                                      |

`none`, `lzw`, `deflate`, `packbits` and `zstd` are sample-lossless at the input's own
precision. `encode_tiff::tests::the_lossless_schemes_are_sample_exact_at_eight_and_sixteen_bits`
verifies the first four with the independent pure-Rust `tiff` crate (whose
`CompressionMethod` has no ZSTD), so ZSTD is verified through libvips' own loader instead
and the test says so.

---

## HEIF / HEIC (`EncodeParams::Heif`) — the bundled `heif-enc` helper (libheif + x265)

Adapter: `crates/do-codecs/src/encode_heif.rs`. libheif 1.23.4 with x265 4.1 (8/10/12-bit)
and libde265 1.1.2; [`heic.md`](heic.md) covers the whole HEVC story. Two argv facts matter
and are encoded in the adapter:

- **`heif-enc` does not permute arguments.** Every option must precede the input filename,
  and the input format is chosen by **file extension only**. The adapter builds the whole
  option list first and passes the scratch `.png` last.
- The plugin's own parameters are read back at run time with `heif-enc -e x265 -P` and
  every value is validated against what the compiled plugin reports, so a setting this
  build cannot accept is refused with the named constraint instead of passed and ignored.

| Setting     | Helper flag               | Units    | Default | Range                                                                                 | Effect                                 | Interactions                                                                               |
| ----------- | ------------------------- | -------- | ------- | ------------------------------------------------------------------------------------- | -------------------------------------- | ------------------------------------------------------------------------------------------ |
| `codec`     | `--hevc -e x265`          | codec    | hevc    | hevc                                                                                  | Which codec encodes the still image    | AV1-in-HEIF is written by the AVIF adapter, and `av1` here is refused with a pointer at it |
| `quality`   | `-q <n>`                  | 0–100    | 75      | 0–100                                                                                 | Lossy quality. **100 is not lossless** | Not passed when `lossless`                                                                 |
| `lossless`  | `-L`                      | boolean  | false   | —                                                                                     | x265 lossless mode                     | Requires 4:4:4; the round trip is verified sample-exact, alpha included                    |
| `chroma`    | `-p chroma=420\|422\|444` | sampling | 4:2:0   | 420, 422, 444                                                                         | Chroma resolution                      | `lossless` requires 444                                                                    |
| `bit_depth` | `-b <n>`                  | bits     | 8       | 8, 10, 12                                                                             | Stored sample precision                | Limited to what the compiled x265 reports                                                  |
| `preset`    | `-p preset=<name>`        | preset   | medium  | ultrafast, superfast, veryfast, faster, fast, medium, slow, slower, veryslow, placebo | x265 speed/compression trade-off       | The plugin's own default is `slow`                                                         |
| `tune`      | `-p tune=<name>`          | tune     | unset   | psnr, ssim, grain, fastdecode                                                         | Which metric x265 optimises for        | The plugin's own default is `ssim`                                                         |

**Deliberately not exposed.** `heif-enc -e x265 -P` also reports `tu-intra-depth`
(default 2, `[1;4]`) and `complexity` (`[0;100]`). Neither has a field in
`do_types::params::HeifParams`, so neither appears as a control: an encoder-internal
transform-depth knob and an unnamed complexity dial are not settings a user can reason
about, and a control without a documented effect is exactly what this page exists to
prevent. They are recorded here so the omission is visible rather than accidental.

**Gated.** Sharp-YUV chroma downsampling is **not available**: the helper is built
`WITH_LIBSHARPYUV=OFF`, so there is no sharp-yuv control for HEIC at all. WebP and AVIF do
offer one, because their engines have it. Standard downsampling is used, and the capability
registry carries this as a named constraint on the HEIC encode contract.

---

## GIF (`EncodeParams::Gif`) — libvips `gifsave` (cgif + libimagequant)

Adapter: `crates/do-codecs/src/encode_gif.rs`. GIF stores at most 256 colours per frame and
one fully transparent palette entry, so **every** GIF encode is lossy and is labelled so.

| Setting                          | `gifsave` option                     | Units       | Default | Range   | Effect                                                                            | Interactions                                                                                                                        |
| -------------------------------- | ------------------------------------ | ----------- | ------- | ------- | --------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| `bit_depth`                      | `bitdepth=<n>`                       | bits        | 8       | 1–8     | Palette size as a power of two                                                    | Also the real colour cap                                                                                                            |
| `interlace`                      | `interlace=true`                     | boolean     | false   | —       | Interlaced GIF                                                                    | —                                                                                                                                   |
| `interframe_max_error`           | `interframe-maxerror=<v>`            | 0–32        | 0       | 0–32    | How different a pixel may be before it is re-encoded rather than left transparent | Above 0 the animation is no longer frame-exact                                                                                      |
| `interpalette_max_error`         | `interpalette-maxerror=<v>`          | 0–256       | 3       | 0–256   | How different a frame's colours may be before a new local palette is written      | —                                                                                                                                   |
| `reuse_palette`                  | `reuse=true`                         | boolean     | false   | —       | Keeps the input's palette instead of requantising                                 | Only meaningful when the source is itself a GIF; otherwise a note says so                                                           |
| `keep_duplicate_frames`          | `keep-duplicate-frames=true`         | boolean     | false   | —       | Preserves frames identical to their predecessor                                   | Off merges them and lengthens the surviving frame's delay                                                                           |
| `palette.dithering`              | `dither=<0..1>`                      | 0.0–1.0     | 1.0     | 0.0–1.0 | Error-diffusion strength                                                          | —                                                                                                                                   |
| `palette.speed`                  | `effort = 11 - speed`                | 1–10        | 4       | 1–10    | Quantisation effort                                                               | Two 1–10 scales in opposite directions; the mapping is documented, not inferred                                                     |
| `palette.max_colors`             | _no direct option_                   | colours     | 256     | 2–256   | Colour ceiling                                                                    | Honoured by lowering `bitdepth` to `ceil(log2(max_colors))`, which is the real cap                                                  |
| `alpha_threshold`                | applied by the adapter before saving | alpha 0–255 | 128     | 0–255   | Alpha below this becomes fully transparent, at or above it fully opaque           | GIF has one-bit transparency, so partial alpha is _always_ thresholded, and the number of pixels changed is reported                |
| `loop_count` (from the sequence) | `loop = loop_count + 1`              | replays     | source  | —       | How many times the animation replays after the first pass                         | libvips' `loop` counts **plays**, the GIF `NETSCAPE2.0` extension counts **replays**; the adapter converts, and 0 (forever) stays 0 |

`palette.quality_min`, `palette.quality_max`, `palette.posterize_bits` and
`palette.last_index_transparent` are libimagequant attributes that `gifsave` does not
expose. They are reported as `not_in_engine` with that reason and repeated in the encode
notes, rather than accepted and dropped.

---

## BMP, ICO, QOI, PNM (`EncodeParams::Bmp` / `Ico` / `Qoi` / `Pnm`) — the `image` crate

Adapter: `crates/do-codecs/src/encode_simple.rs`. All four are lossless for the sample
types they accept; 16-bit or float input is either preserved (PNM) or **refused** rather
than quietly quantised (QOI), and where a reduction does happen (BMP) it is recorded.

| Format | Setting       | Engine field                     | Units   | Default  | Effect                                              | Interactions                                                               |
| ------ | ------------- | -------------------------------- | ------- | -------- | --------------------------------------------------- | -------------------------------------------------------------------------- |
| BMP    | `keep_alpha`  | `BmpEncoder` colour type         | boolean | true     | 32-bit BGRA instead of 24-bit BGR                   | Turning it off discards the alpha channel — a real loss, and reported      |
| ICO    | `sizes`       | `ico::IconDir` entries           | px      | source   | One entry per size, generated by downscaling        | Every size must be ≤ 256 px; larger is rejected, never silently shrunk     |
| ICO    | `png_entries` | `ico::IconImage` encoding        | boolean | true     | Stores each entry as PNG rather than a 32-bit BMP   | PNG entries are much smaller but unreadable by very old Windows versions   |
| ICO    | `kernel`      | libvips `thumbnail_image` kernel | kernel  | lanczos3 | Resampling filter for the generated smaller entries | Only applies to entries smaller than the source                            |
| QOI    | `linear_flag` | `qoi::ColorSpace`                | boolean | false    | Sets the header's colourspace byte                  | Informational only: no sample changes                                      |
| PNM    | `ascii`       | `PnmEncoder` sample encoding     | boolean | false    | Plain-text P1/P2/P3 instead of the binary variants  | Much larger files; PAM is required for alpha, and ASCII + alpha is refused |

---

## Decode-only formats

SVG, PSD, OpenEXR, JPEG 2000, TGA and camera RAW have no encode parameters, because this
build does not write them: `registry::encoder_for` refuses each with a reason and a next
step. Their decode-side behaviour, including the constraints that cannot be lifted here, is
in [`capability-matrix.md`](capability-matrix.md).

Two decode-side facts belong on this page, because they change what a _number_ means:

- **OpenEXR** is read through libvips' `openexrload`, which uses the IlmImf **C** interface
  (`ImfRgba` — four `half` values). A `FLOAT`-channel EXR is therefore rounded to 16-bit
  float on load: `1/7` comes back as `0.14282227`. The reported precision is `float16`, not
  `float32`, because 16-bit float is what actually survived. `openexrload` also always
  returns four bands, so whether the file carried an `A` channel cannot be established and
  the alpha channel is reported as "association unknown".
- **JPEG 2000** is read through `jp2kload`, whose `n-pages` reports the codestream's
  **resolution levels**, not separate images — six for the 320×240 corpus fixture, with
  `[page=1]` loading it at 160×120. One frame is reported, and any frame index above 0 is
  out of range rather than a smaller copy of the same picture.
