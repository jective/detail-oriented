# DetailOriented Pro — Manual

Offline image compression and conversion. Windows x64, macOS (Apple Silicon) and Linux x86-64. Nothing leaves the machine; no telemetry.

## Layout

Three panels: **Queue** (left) · **Viewer** (centre) · **Export settings** (right). Below ~1100 px width they become tabs. Header: brand, dialogs (Metadata, Histograms, Metrics, Optimize, Presets, Projects, Capabilities, Help), theme, **Export…**. Status bar: queue totals, canvas path, IPC mode, version. Panel widths, theme, Advanced/Explain toggles persist.

## Queue

- Add: **Ctrl+O** files · folder button (recursive; symlinks off by default) · drag-and-drop files/folders.
- Scanning is incremental and cancellable; duplicates (same canonical path) are skipped; nothing is decoded to list it.
- Filter box, sort (name/size/status/savings), Filters (status, format), multi-select (Shift/Ctrl, **Ctrl+A**), **Delete** removes.
- Row: thumbnail, name, path, source size → output size, saving % (can be negative), status badge, error on hover. "—" = unknown, never 0.
- Context menu: remove, reveal in file manager, reset overrides, retry failed, re-inspect.

## Viewer

Modes: Split · Side by side · Toggle · Loupe · Difference. Zoom Fit…3200 %. Pixel grid ≥ 800 %. Alpha background: checker/black/white/custom. Frame/page bar for animations and multipage files.

Badge (always shown): **No preview** · **Preview pending** · **Approximate** (reduced/crop encode; size is an estimate) · **Exact export** (full encode with metadata, decoded from the artifact; size is authoritative and reused by Export while source, settings and profiles are unchanged).

Basis: **Compression only** (output vs processed pre-encode) · **Total processing change** (output vs original at common geometry).

Pixel inspector (**I**): source sample · output sample · display RGB, labelled separately. HDR sources: SDR-rendering label.

## Export settings

Order applied: orientation → crop → denoise → resize → sharpen → colour → metadata → encode → verify.

**Destination**: formats this build cannot write are listed disabled with the reason. Switching formats migrates compatible parameters and lists what was dropped.

**Advanced** toggle reveals hidden parameters (header counts them). **Explain** toggle shows one-line effects. **ⓘ** on any control: range and provenance ("probed from this build"), default, engine field it maps to, interactions.

**Change summary**: effective contract + one chip per change (geometry, chroma, quantization, denoise, sharpening, bit depth, gamut, alpha, metadata, frames, palette); chips marked when information is discarded. Blocking errors inline.

**Selected only** toggle writes overrides for selected items; **Mixed** marks disagreeing values. Undo/redo per parameter change (**Ctrl+Z / Ctrl+Y**); per-section reset.

### Loss contract (choose one; validated against every other setting)

1. Original file preservation — byte identity, digest-verified.
2. Reversible JPEG storage — JPEG→JXL; original JPEG reconstructed and digest-matched.
3. Decoded-sample lossless — exact samples at source precision incl. alpha and RGB under alpha 0; verified with an independent decoder.
4. Appearance optimisation — may alter hidden RGB, representation, metadata.
5. Visually similar lossy — codec parameters + measured scores.

Locks: samples · alpha · metadata · geometry. Lossless contracts reject resize, denoise, sharpen, palette, precision reduction, gamut conversion, alpha flattening, lossy chroma. Quality 100 is not lossless.

### Codec parameters (engine field in brackets)

**JPEG** — engine MozJPEG | Jpegli. Quality 1–100, or Jpegli distance 0.01–25. Chroma 4:4:4/4:2:2/4:2:0/4:4:0; grayscale. Scan: baseline / simple progressive / MozJPEG optimised scans. Optimise Huffman. MozJPEG: trellis (AC/DC/EOB), overshoot deringing, quant table 0–8 (Annex K, flat, MS-SSIM, ImageMagick, PSNR-HVS, Klein, Watson, Ahumada, Peterson), luma/chroma quality, smoothing 0–100, restart interval, DC scan opt 0–2. Jpegli: adaptive quantisation, XYB (needs 4:4:4; display depends on ICC support), std quant, fixed code. Lossless transforms (JPEG source only): optimise, progressive, rotate 90/180/270, flip, MCU-aligned crop, trim; MCU alignment is reported.

**PNG** — OxiPNG level 0–6, filters (None/Sub/Up/Average/Paeth/MinSum/Entropy/Bigrams/BigEnt/Brute), Deflate: libdeflate 1–12 or Zopfli iterations 1–255, interlace, representation reduction (lossless), palette (libimagequant: colours 2–256, quality min/max, speed 1–10, dithering 0–1, posterize bits, last index transparent — lossy, explicit), transparent-pixel policy Preserve | AllowAlter, strip safe chunks, bit depth 8/16.

**WebP** — lossless, quality 0–100, method 0–6, preset, lossless preset 0–9, near-lossless 0–100, exact (RGB under alpha 0), sharp YUV, SNS 0–100, filter strength 0–100, sharpness 0–7, strong/auto filter, alpha compression/filtering/quality, passes 1–10, segments 1–4, target size. Lossy WebP is always 4:2:0. Animation: kmin/kmax, mixed, minimise size.

**AVIF** (avifenc, aom encoder) — lossless (8-bit, identity matrix, verified), quality 0–100, alpha quality, speed 0–10, depth 8/10/12, chroma 4:4:4/4:2:2/4:2:0/4:0:0, range full/limited, sharp YUV, tile rows/cols log2, autotiling, threads, CICP override, aom tune.

**JPEG XL** (libjxl 0.12) — mode VarDCT | Lossless | Modular lossy | JPEG reconstruction. Distance 0–25, effort 1–10, decoding speed 0–4, progressive, alpha distance, premultiplied alpha, keep original colour space, container, photon noise ISO, bit depth. Reconstruction stores original JPEG bytes and is digest-verified.

**TIFF** (libvips) — compression none/LZW/Deflate/PackBits/ZSTD/JPEG/WebP/CCITT G4, predictor, quality, level, tiled + tile size, pyramid, BigTIFF, bit depth 1/2/4/8/16, premultiplied alpha, pages preserve-all / select / separate files.

**HEIC** (libheif + x265, from-source helper) — quality 0–100, lossless (4:4:4), chroma 420/422/444, depth 8/10/12, preset ultrafast…placebo, tune psnr/ssim/grain/fastdecode. No sharp-YUV.

**GIF** — palette (as PNG), bits 1–8, interlace, inter-frame max error 0–32, inter-palette max error 0–256, reuse palette, keep duplicate frames, alpha threshold 0–255.

**BMP** keep alpha (32-bit) · **ICO** sizes ≤ 256 each, PNG or BMP entries, kernel · **QOI** linear flag · **PNM** ascii · **APNG** PNG params + loop count.

Decode-only: SVG (resvg; explicit size/DPI/background; no network or external files), PSD (composite only), EXR (half precision), JPEG 2000.

### Geometry

Orientation: apply once (tag → 1) | preserve tag. Crop (anchor, rounding). Resize: none · absolute (aspect lock) · percent · long/short edge · fit within · fill+crop (anchor incl. attention) · physical size at ppi. Kernels: nearest, box, bilinear, Catmull-Rom, Mitchell-Netravali, Lanczos2/3, Magic Kernel Sharp 2013/2021. Linear-light resampling (colour-managed). Premultiply during filtering. Upscale off by default. **Density** (ppi/ppcm/ppm; preserve/set/remove) never changes pixels; print size shown live.

### Colour

ICC action: preserve · assign (interpretation only, untagged input) · convert (profile, intent perceptual/relative/saturation/absolute, black-point compensation, embed) · strip · embed. Built-in generated profiles: sRGB, linear sRGB, Display P3, Rec.2020, ClayRGB (1998 primaries), LargeRGB, Gray 2.2, Gray sRGB, Lab D50; user ICC files accepted. Policies: untagged RGB (assume sRGB / selected / refuse), untagged CMYK (require profile / selected), ICC-vs-CICP conflict, malformed profile. HDR: preserve-or-fail | tone-map (Reinhard luminance / clip, target nits). Soft proof (preview only): proof profile, intent, paper/ink simulation, gamut warning colour. Previews are tagged sRGB; the OS/webview does display conversion.

### Metadata

Policy: preserve compatible · privacy-safe (drops GPS, serials/IDs, MakerNote, thumbnail, edit history; optional timestamps) · attribution only · custom groups · strip optional. ICC is handled by Colour, not here. Orientation/dimensions/resolution rewritten after transforms; stale thumbnails never copied. Dropped-field report per item; optional JSON sidecar; preserve mtime.

### Preprocessing (off by default)

Denoise: bilateral (σ spatial px, σ range, luma/chroma) | non-local means (strength, patch, search window, luma/chroma). Unsharp mask: amount, radius px, threshold, luma only. Costs at 1024²: bilateral ~0.3 s, NLM ~1.6 s, USM ~0.04 s.

### Protection masks

Rectangle/polygon regions on the viewer; feather px, strength 0–1, enable, invert. Limit preprocessing to/away from regions; region metrics. Masks do not alter codec quantisation. Saved in projects.

## Dialogs

**Export…** — location (same folder | folder, preserve hierarchy), naming template `{name} {ext} {format} {index} {width} {height} {date:FMT} {counter:N} {quality} {parent}`, collision Skip | Rename | Overwrite | Backup, only-keep-smaller (complete outputs compared; conversion respected), preserve mtime. Preflight lists duplicates, reserved names, case collisions, long paths, source = destination, traversal, output-inside-source; overwrites must be confirmed by list. Progress by stage (queued, inspecting, decoding, processing, encoding, verifying, writing; indeterminate where the codec gives no percentage). Pause = between files. Cancel, retry failed, report JSON/CSV. Temp files written on the destination volume, verified, atomically replaced; sources never deleted. Journal allows resume after revalidation.

**Optimize to Target** — max bytes and/or min score (SSIMULACRA2 / Butteraugli / PSNR), candidate and time budget. Varies the primary quality parameter; every candidate is a complete encode; non-monotonic behaviour handled; reports infeasible. Apply the winner.

**Metrics** — SSIMULACRA2 (higher better, 100 = identical), Butteraugli max + 3-norm (lower better), PSNR dB; libjxl 0.12 reference tools. Extent: full image / crop / region / sampled. Alpha composited on black/white/custom; separate alpha-difference view. Maps: Butteraugli (real distmap), abs RGB/luma/chroma, alpha — each with legend, amplification, colouring. HDR scored as its SDR rendering.

**Histograms** — source / processed / decoded output; source-referred (backend) or display-referred (panel), labelled; clipping counts.

**Metadata** — dimensions, density, orientation, precision, channels, alpha, variant, ICC summary, CICP, chroma, frames/pages, size, blocks, policy outcome.

**Presets** — versioned JSON; save/rename/delete/import/export; validation names missing engines. Built-ins: Web Balanced (MozJPEG q82 4:2:0 progressive, fit 2048) · Web Small (AVIF q45 s6, fit 1600) · High Fidelity (JXL d0.8 e8, lossy) · Verified Pixel Lossless (PNG, hidden RGB preserved, verified) · Reversible JPEG Archive (JXL reconstruction) · Print Geometry 300 DPI (density only, no resample).

**Projects** — queue references, settings, masks, output, view state; no pixels. Reload reports missing/changed files.

**Capabilities** — probed engines (version, licence, availability, gate reason), per-format contracts, parameter ranges, resource limits.

## Keyboard

Space toggle before/after · 1/2/3 fit/100%/200% · +/− zoom · 0 reset · arrows pan (Shift larger) · [ ] split · , . frame · G grid · I inspector · Ctrl+E exact preview · Ctrl+O add · Ctrl+A select all · Delete remove · Ctrl+Z / Ctrl+Y undo/redo · F1 shortcuts · Esc close/cancel mask.

## Limits

65 500 px per side · 4×10⁹ samples · 64 MiB metadata · 10 000 frames · 32 GiB temp per job · 1 h per operation. Exceeding fails the item before allocation. SVG: no network, no external files, bounded entity expansion.
