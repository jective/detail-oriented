# Running DetailOriented Pro, and what has actually been observed

This file records **measurements**, not intentions. Every number and every path below was
produced by a command listed here, on the machine used for
development (Windows 11 x64, 12 logical CPUs, 32 GB
RAM), on **2026-09-08**. Where something was not run, it says so.

---

## 1. How to run it

```pwsh
# 1. the bundled native runtime (once per checkout)
pwsh scripts/fetch-native.ps1

# 2. the worker, staged where the app looks for it
pwsh scripts/stage-sidecar.ps1 -Profile debug

# 3a. the normal loop
cargo tauri dev

# 3b. or, without the tauri CLI: build the app, start the dev server, launch the exe
cargo build -p detail-oriented
pnpm dev                       # serves http://localhost:1420, which the debug build loads
target\debug\detail-oriented.exe
```

`scripts/stage-sidecar.ps1` writes `src-tauri/binaries/do-worker-<triple>.exe`; `cargo build`
also leaves `target/debug/do-worker.exe`. `AppPaths::resolve` finds either (see
[§4](#4-where-the-app-looks-for-things)).

### The start-up self-check

```pwsh
target\debug\detail-oriented.exe --smoke
```

Opens the window, waits for it to become visible, spawns a `do-worker`, runs the capability
probe, and exits **0** if at least one engine is available or **70** with a reason on stderr
if not. This is the check workstream E asked for for the clean-machine CI job: it turns "did
the installer produce a working app?" into an exit code instead of a screenshot.

Observed:

```
> target\debug\detail-oriented.exe --smoke
EXITCODE=0
stderr: smoke: ok, 16 engine(s) available
```

---

## 2. Milestone 2 — "a running desktop app with one exact encode/decode path"

### 2.1 The window opens and the UI is talking to the real backend

![The application window on launch](screenshots/app-window-launch.png)

`docs/dev/screenshots/app-window-launch.png` (1456×939, captured with `PrintWindow` +
`PW_RENDERFULLCONTENT` against the live `Tauri Window`).

What this screenshot is evidence _of_, specifically:

- the status bar reads **`native IPC · v0.1.0`** — the frontend is on `RealIpc`, not
  `FakeIpc`; in demo mode the header says "Demo data — no real encoding" instead;
- the WebP parameter rows read **"range probed from this build"**, i.e. the ranges came from
  the capability registry a real `do-worker` produced, not from hard-coded defaults;
- `canvas: offscreen` — `OffscreenCanvas` was detected in this webview.

### 2.2 An exact export preview, from a real encode and a real decode

![An exact export preview of the JPEG fixture](screenshots/app-preview-exact.png)

`docs/dev/screenshots/app-preview-exact.png` (1456×939).

The item is `fixtures/generated/photo_synthetic_q92_420.jpg` (286 269 bytes, BLAKE3
`9609f4de…dd92c`), destination WebP at the frontend's default quality 78. The panel reports:

```
Output size: 146 KiB  −47.8%
149,554 bytes
Measured from the complete encoded artifact with metadata muxed, then decoded for display.
This is the size the export will write.
Rendered in 414 ms. Cache key 4cbda2b35462634017507ea7…
```

The viewer is showing the decoded output beside the processed pre-encode reference, and the
change summary lists the two real losses (`chroma`: 4:2:0 subsampling, `quantization`: WebP
quality 78) rather than a generic warning.

### 2.3 The whole IPC surface, driven through the app's own channel

The click-through was driven by evaluating JavaScript **in the running app's webview** over
the WebView2 DevTools protocol, so every call went through
`window.__TAURI_INTERNALS__.invoke` — the same channel the buttons use. No synthetic mouse
or keyboard input was used (this is a shared, interactive desktop).

```pwsh
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS='--remote-debugging-port=9222'
target\debug\detail-oriented.exe
# then a small CDP client issued the commands below
```

Observed, in order:

| Step                                 | Result                                                                                                                                                                                          |
| ------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `app_version`                        | `0.1.0`                                                                                                                                                                                         |
| `capabilities`                       | **16 engines, 16 available, 18 formats**; libvips `8.18.6`, mozjpeg `mozjpeg-sys 2.2.3 (libjpeg API 62)`, libjxl `0.12.0 (without JPEG transcoding …)`                                          |
| `add_dropped_paths` + `queue_list`   | 1 item, `photo_synthetic_q92_420.jpg`, 286 269 bytes                                                                                                                                            |
| `inspect_item`                       | `jpeg 1024x768 int8 chroma=yuv420 progressive=false 286269 bytes`, variant `baseline JPEG, 8-bit, 3 components, 4:2:0, 1 scan`, digest `9609f4de…dd92c`                                         |
| `thumbnail(160)`                     | `160x120` at `http://do-artifact.localhost/<handle>`; fetched from the page: **HTTP 200, `image/png`, 30 874 bytes**, PNG magic `89 50 4E 47 …`                                                 |
| `migrate_settings(→ jpeg)`           | encoder block replaced with `mozjpeg q85 yuv420`, one note explaining the replacement                                                                                                           |
| `validate_settings`                  | 0 errors, 0 warnings, effective contract `visually_similar_lossy`                                                                                                                               |
| `preview_request` **approximate**    | `{kind: estimate, bytes: 149554, basis_note_index: 0}`, three `1024x768` `srgb8-display` buffers, 385 ms                                                                                        |
| `preview_request` **exact**          | `{kind: exact, bytes: 149554}` plus an `encoded_artifact` handle, 379 ms                                                                                                                        |
| display buffer fetched from the page | **HTTP 200, `image/png`, 1 336 645 bytes, `createImageBitmap` decoded 1024×768**                                                                                                                |
| `histograms(item, cache_key)`        | source / processed / decoded_output, each 256 bins × 3 channels (R,G,B), `display_referred=false`, 786 432 px, interpretation "source-referred samples at their own precision and colour space" |
| `histograms` with a **stale** key    | refused: `incompatible_parameters`, "The settings changed since that preview was made"                                                                                                          |
| `preflight`                          | 1 issue (`disk_space_unknown`, info), 0 overwrites                                                                                                                                              |
| `batch_start` → `batch_status`       | `total=1 complete=1 failed=0 skipped=0 last_seq=11`                                                                                                                                             |

The batch wrote:

```
photo_synthetic_q92_420.jpg  ->  photo_synthetic_q92_420-e2e.webp
286269 -> 149554 bytes, savings 0.4776, contract visually_similar_lossy
verification: not_verified — "this build has no decoder for WebP other than the encoding
              engine, so the check would not be independent"
engines: [libvips ""], [libvips "8.18.6"], [libwebp "1.6.0 (mux 1.6.0)"], [lcms2 "lcms2 2.19"]
metadata_changes: []
```

On disk afterwards, in `target/e2e-out/ui-src/`:

```
149554  photo_synthetic_q92_420-e2e.webp
286269  photo_synthetic_q92_420.jpg     (the source, unchanged)
```

> The export step used `OutputLocation::SameFolder` into a **copy** of the fixture (under
> `target/e2e-out/ui-src`) rather than a picked output folder, because `pick_output_folder`
> opens a native modal dialog that no automated caller can answer. Writing into
> `fixtures/generated` would have polluted the corpus.

### 2.4 The same path with no webview at all

`crates/do-scheduler/tests/e2e_real_worker.rs` runs the real `do-worker`, the real codecs
and the real `do_fs::writer::commit` with no UI, so the encode path is covered by
`cargo test` and not only by the walk-through above.

```pwsh
cargo test -p do-scheduler --test e2e_real_worker -- --nocapture --test-threads=1
```

```
E2E OUTPUT fixtures/generated/photo_synthetic_q92_420.jpg -> target/e2e-out/batch/photo.jpg
           286269 -> 124328 bytes, savings 56.6%
           verification NotVerified { reason: "this build has no decoder for JPEG other than
                        the encoding engine, so the check would not be independent" }
           engines [(Libvips, ""), (Libvips, "8.18.6"),
                    (Mozjpeg, "mozjpeg-sys 2.2.3 (libjpeg API 62)"), (Lcms2, "lcms2 2.19")]

E2E OUTPUT fixtures/generated/flat_shapes_rgba_640x480.png -> target/e2e-out/batch/shapes.png
           4192 -> 1614 bytes, savings 61.5%
           verification Reopened { decoder: PngCrate }        <-- a real independent check
           engines [(Libvips, "8.18.6"), (Oxipng, "10.2.1"), (PngCrate, ""),
                    (PngCrate, "0.18.1"), (Lcms2, "lcms2 2.19")]

E2E READBACK photo_synthetic_q92_420.jpg -> target/e2e-out/readback/photo-readback.png
             1024x768 Int8 866833 bytes    (re-inspected by a separate worker process)

test result: ok. 2 passed; 0 failed
```

Files still present after the run:

```
124328  target/e2e-out/batch/photo.jpg
  1614  target/e2e-out/batch/shapes.png
866833  target/e2e-out/readback/photo-readback.png
```

The PNG item is the strongest single piece of evidence in this document: `Reopened {
decoder: PngCrate }` means the app wrote the file, then **re-opened it with a decoder that
is not the encoder** and compared. The JPEG and WebP items say `NotVerified` with the reason
— this build has only one reader for those formats — which is the honest answer rather than
a self-signed claim.

---

## 3. Two integration bugs this exercise found

Both were invisible to every unit test and to the frontend's `FakeIpc`, and both broke the
app completely. They are recorded because "the tests were green" was true in both cases.

### 3.1 `inspect_item` deadlocked the queue for the rest of the session

```rust
// before
if let Ok(mut entry) = state.queue.read().get(&id) {
    entry.public.info = Some(info.clone());
    state.queue.write().put(entry);      // <- deadlock
}
```

In edition 2021 a temporary created in an `if let` **scrutinee** lives until the end of the
whole `if let`, so the read guard was still held when the write was taken, and
`parking_lot::RwLock` is not reentrant. The first `inspect_item` of a session hung forever
and took every later queue command with it — including `queue_list`, which is why the
symptom was "the app stops responding to everything".

Fixed by `Queue::set_info`, which takes one write lock; the shape that used to deadlock is
now impossible to write. Regression test:
`state::tests::attaching_an_inspection_result_needs_only_a_write_lock`.

### 3.2 Every preview and thumbnail failed with `TypeError: Failed to fetch`

The page and the artifact scheme are **different origins** —
`http://localhost:1420` (or `http://tauri.localhost` in a packaged build) fetching
`http://do-artifact.localhost/<handle>`. An `<img src>` does not care, but
`src/ipc/artifacts.ts` uses `fetch` + `createImageBitmap`, which does. Without
`Access-Control-Allow-Origin` the response was discarded with an opaque network error, and
the previous `Cross-Origin-Resource-Policy: same-origin` header would have blocked it too.

Fixed in `src-tauri/src/artifact.rs`: the request's `Origin` is echoed, the `X-DO-*`
geometry headers are listed in `Access-Control-Expose-Headers`, `OPTIONS` is answered, and
the resource policy is `cross-origin`. §2.3 above shows the fetch succeeding afterwards.

### 3.3 (frontend) `request_id` was a `bigint`, which cannot be JSON-serialised

`ts-rs` maps Rust's `u64` to `bigint`, so `src/store/preview-store.ts` generates request ids
as `1n`, `2n`, … — and Tauri's `invoke` serialises arguments with `JSON.stringify`, which
throws `TypeError: Do not know how to serialize a BigInt`. Every preview failed with
"The preview could not be scheduled. Error code: internal".

Fixed inside `src/ipc/commands.ts` (the frontend's own IPC boundary): `call()` walks the
argument payload and converts `bigint` to `number`, throwing with the field path if a value
is too large for a double rather than rounding it. The wire format was always a JSON number,
so this makes the payload match the format Rust reads; no store or component changed.

---

## 4. Where the app looks for things

Resolved by `src-tauri/src/paths.rs`, logged at start-up, and shown in the About panel when
a development override was used. Observed on this machine:

```
resolved application paths
  worker  = …\target\debug\do-worker.exe
  native  = \\?\…\target\debug\native
  scratch = …\AppData\Local\org.detailoriented.pro\scratch\<session>
  dev_overrides = false
scheduler started plan = 4 workers × 3 codec threads (4.0 GiB per worker of a 23.8 GiB budget)
```

| Thing         | Installed layout                                   | Development layout                                                               |
| ------------- | -------------------------------------------------- | -------------------------------------------------------------------------------- |
| worker        | `<exe dir>\do-worker.exe`                          | `target\<profile>\do-worker.exe`, or `src-tauri\binaries\do-worker-<triple>.exe` |
| native bundle | `<resource dir>\native` (flat, from `native/dist`) | `<root>\native\win-x64\bin` (nested, from `fetch-native.ps1`)                    |
| scratch       | `<app cache dir>\scratch\<session>`                | same                                                                             |
| data/journal  | `<app data dir>\batches.sqlite`                    | same                                                                             |
| settings      | `<app config dir>\settings.json`                   | same                                                                             |

`native_dir` is always the **bin** directory — the thing `--native`,
`do_pipeline::Env::native_dir` and `do_codecs::CodecContext::native_bin_dir` all mean —
and `native_root` is what `DO_NATIVE_DIR` is set to for the worker, because
`do_vips::default_native_bin_dir` appends `<platform>/bin` to it. Both layouts are covered by
tests in `paths.rs`.

---

## 5. Test results (2026-09-08)

| Command                                                                                                            | Result                                                      |
| ------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------- |
| `cargo test -p do-fs`                                                                                              | **56 passed, 0 failed**                                     |
| `cargo test -p do-presets`                                                                                         | **45 passed, 0 failed**                                     |
| `cargo test -p do-scheduler` (lib)                                                                                 | **43 passed, 0 failed**                                     |
| `cargo test -p do-scheduler --test scheduler_integration`                                                          | **26 passed, 0 failed** (~20 s, real child processes)       |
| `cargo test -p do-scheduler --test e2e_real_worker`                                                                | **2 passed, 0 failed** (real codecs)                        |
| `cargo test -p do-worker` (lib)                                                                                    | **5 passed, 0 failed**                                      |
| `cargo test -p do-worker --test worker_protocol`                                                                   | **11 passed, 0 failed** (5 of them against the real bundle) |
| `cargo test -p detail-oriented` (lib)                                                                              | **60 passed, 0 failed**                                     |
| `cargo test -p detail-oriented --test command_names`                                                               | **4 passed, 0 failed**                                      |
| `cargo clippy -p do-fs -p do-scheduler -p do-presets -p do-worker -p detail-oriented --all-targets -- -D warnings` | clean                                                       |
| `pnpm typecheck` / `pnpm lint` / `pnpm test`                                                                       | pass / pass / **138 passed**                                |

Reproduce the lot with:

```pwsh
pwsh scripts/fetch-native.ps1                     # once
cargo build -p do-worker
cargo test -p do-fs -p do-presets -p do-scheduler -p do-worker -p detail-oriented
pnpm typecheck; pnpm lint; pnpm test
```

---

## 6. What has **not** been observed

Stated plainly, because a gap read as covered is worse than a gap.

1. **No installer has been built or run.** `cargo tauri build` was not executed, so the
   _installed_ layout in §4 is a code path with unit tests behind it, not a thing that has
   been seen working. `scripts/release/smoke-check.ps1` + `--smoke` is the intended check.
2. **No mouse or keyboard input was ever synthesised.** §2.3 drove the store and command
   layers directly. Buttons, drag-and-drop gestures, keyboard navigation and the native
   dialogs (`pick_sources`, `pick_source_folders`, `pick_output_folder`, `preset_import`,
   `batch_report`) have therefore **not** been clicked. The commands behind them are
   implemented and compile; their dialogs are unexercised.
3. ~~**The metrics path was not run end to end.**~~ **Closed by integration pass I2** —
   see § 7 below: SSIMULACRA2, Butteraugli and PSNR were all produced through the running
   app on a WebP q78 exact preview, and both difference maps were fetched by the page over
   `do-artifact://`.
4. **The target search was not run end to end** through the app either; its algorithm is
   covered by `src-tauri/src/target.rs`'s own tests against a fake measurer.
5. macOS and Linux were not covered by this session; see [STATUS.md](STATUS.md).
6. **A batch larger than two items has not been run through the real codecs.** The
   20 000-file behaviour is covered against `fake_worker`, not against libvips.
7. **Separate-files export has not been run against a real multi-page source.** The
   planning (one destination per frame, inspected first, preflighted and authorised
   individually) and the frame-index-keyed commit are implemented and tested, but no
   multi-page fixture has actually been exported that way.
8. **`Verification::Reopened` has only been observed for PNG.** JPEG, WebP and the other
   destinations report `NotVerified` with a reason in this build because there is only one
   reader for each; that is correct behaviour, not a verified round trip.

---

## 7. Metrics through the UI path (integration pass I2, 2026-09-08)

This is the section § 6 item 3 used to say did not exist. It closes workstream D's first
"D2 → backend" defect: `metrics_request` could not work at all, because the
`MetricsBuffers` the page can build name **artifact-registry handles for PNG copies**, and
`do_metrics::image::load` wants **raw sample blocks at scratch-relative paths** — blocks
that `Publisher::display` had already deleted. Every measurement from the UI failed with
`io — could not read the pixel buffer …\<handle>`.

The fix taken is the one D asked for as preferred: `metrics_request` fills `MetricsBuffers`
itself, from the preview memo keyed by `cache_key` — the same memo `histograms` already
uses — and the page's descriptors are discarded. `Publisher::display` no longer deletes the
raw block of a _live_ preview's three comparison buffers; the memo owns them and the next
preview of that item releases them. Details and rationale:
`src-tauri/src/commands/interactive.rs` (`PreviewHost`).

### 7.1 How this was run

```pwsh
pwsh scripts/stage-sidecar.ps1 -Profile debug     # do-worker → src-tauri/binaries
cargo build -p detail-oriented                    # target/debug/detail-oriented.exe
# a Vite dev server was already serving http://localhost:1420 and was reused
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = '--remote-debugging-port=9222'
Start-Process target\debug\detail-oriented.exe -ArgumentList '--remote-debugging-port=9222'
```

Everything below was then driven **inside the page** over the WebView2 DevTools protocol —
page-scoped `Runtime.evaluate` only, no synthesised desktop input — through
`window.__TAURI_INTERNALS__.invoke` and `plugin:event|listen`, with the export settings
imported from the frontend's own `src/settings/defaults.ts` (`defaultExportSettings("webp")`,
which is lossy WebP at **quality 78, method 4**). The metrics request carried
**only what the page can produce**: the `cache_key` and the three `PixelBufferDesc`s out of
the `PreviewResult` it had just received, exactly as `src/store/metrics-store.ts` builds
them.

### 7.2 What came back

| Step                      | Observed                                                                                            |
| ------------------------- | --------------------------------------------------------------------------------------------------- |
| `add_dropped_paths`       | `photo_synthetic_1024x768.png`, 1 231 056 B, one queue entry                                        |
| `inspect_item`            | `png 1024x768`, "PNG 8-bit RGB"                                                                     |
| `preview_request` (exact) | `fidelity: exact`, `byte_count: { exact, 141176 }`, buffers 1024×768, cache key `249e5de659e029d3…` |
| page's buffer handles     | three opaque registry tokens (e.g. `6a4fd4229ba04952ad69eea03afe1ad0`) — not scratch paths          |
| `metrics_request`         | accepted; result on `metrics://result` after **2 045 ms** of worker time                            |

Scores, scope `full image (1024×768)`, basis "decoded output vs the processed pre-encode
reference (compression only)", composited on black:

| Metric          | Value        | Secondary         | Engine                                            |
| --------------- | ------------ | ----------------- | ------------------------------------------------- |
| **SSIMULACRA2** | **65.84**    | —                 | `ssimulacra2_tool`, libjxl 0.12.0 (build 4128790) |
| **Butteraugli** | **2.799**    | 3-norm **1.3575** | `butteraugli_tool`, libjxl 0.12.0 (build 4128790) |
| **PSNR**        | **35.25 dB** | —                 | `builtin` (0.1.0)                                 |

Difference maps — both are real artifacts, and both were **fetched by the page** over
`http://do-artifact.localhost/<handle>`:

| Map           | Geometry | Legend                                                                     | Fetched by the page                        |
| ------------- | -------- | -------------------------------------------------------------------------- | ------------------------------------------ |
| `butteraugli` | 1024×768 | 0.01648 … 2.79879                                                          | HTTP **200**, `image/png`, **1 633 801 B** |
| `abs_luma`    | 1024×768 | 0 … 1 (largest difference actually present 0.086622, stated in the legend) | HTTP **200**, `image/png`, **550 571 B**   |

The Butteraugli map's legend maximum equals the reported Butteraugli score to every digit
(2.7987895011901855 vs 2.7987895012), which is what it should be: the legend comes from
`--rawdistmap` and the score from the same run.

The same three numbers come out of the automated test that drives the same host code —
`cargo test -p detail-oriented --test real_worker_paths`
`metrics_through_the_app_host_work_from_what_the_page_can_actually_send` prints
`SSIMULACRA2 65.84, Butteraugli 2.799 (3-norm 1.357537), PSNR 35.25 dB` — so the UI run and
the test agree rather than each quoting itself.

The run was repeated after a page reload with the React shell fully rendered, and produced
identical scores (worker time 2 346 ms) with **new** page handles, confirming that the
superseded preview's retained raw blocks are released and the new ones published.

### 7.3 `probed_at` and "as probed at startup"

The About panel's own sentence is "What this installation can actually do, as probed at
startup from the engines it loaded", and its Engines tab prints `Probed at` raw. Observed
after this change: **`2026-09-07T19:04:05Z`** for an app launched at 19:03 UTC.

- There is **no cross-launch cache**. The registry lives in `AppState::capabilities`
  (`RwLock<Option<…>>`) and dies with the process; `probed_at` is `chrono::Utc::now()`
  inside the worker at the moment of the probe.
- The probe is now genuinely **at start-up**: `commands::app::probe_at_startup` is spawned
  from `setup`, so `probed_at` is the session's start time rather than whenever the page
  first asked, and the panel's sentence is literally true. Nothing waits for it.
- The value is a **UTC instant**. This machine is UTC+12, so for half of every day the raw
  string carries the _previous_ calendar date — which is what led D2 to read a fresh probe
  as a cached one. The Limits tab already localises it (`formatTimestamp`); the Engines tab
  prints the raw instant. `probed_at` is now emitted with second precision and a `Z`
  suffix (`to_rfc3339_opts(SecondsFormat::Secs, true)`), matching every other timestamp
  this project writes, instead of a nine-digit fraction and a `+00:00` offset.

### 7.4 What this run did **not** cover

1. **No mouse or keyboard input was synthesised**, still. The Metrics dialog's own buttons
   were not clicked; the commands behind them were invoked from the page.
2. **The React shell was blank at first launch.** `#root` had zero children and the metrics
   flow was driven purely through `invoke`. A page reload rendered the full shell (header,
   three panels, the About dialog) and the run was repeated successfully. The cause was a
   concurrent frontend edit being served by the shared dev server while this pass ran, not
   anything in this pass — `pnpm typecheck` was failing at the same moment on `hint` →
   `info` prop renames in `src/components/ui/{primitives,fields}.tsx`, which no Rust change
   can affect. Both gates were green again by the end of the pass (`pnpm typecheck` 0
   errors, `pnpm test` 13 files / 161 tests / 161 passed).
3. **Only `AnalysisExtent::FullImage`.** The region path (where `region_rect` is still
   taken from the page, because nothing else can resolve a protection-region id to pixels)
   is covered by unit tests, not by a run through the window.
4. **Only an SDR source.** `sdr_path` is now derived from the preview's own
   `sdr_rendering_of_hdr` plus the settings' HDR policy; the HDR branch is covered by
   `the_sdr_path_is_derived_from_the_preview_not_asserted_by_the_caller`, not by an HDR file
   through the app.

## Disk hygiene

Parallel agents built into separate `CARGO_TARGET_DIR`s to avoid file locks; each full
workspace build is 20–35 GB of cargo output, and at one point `target/` held 66 GB
(`debug` 34 GB, `integ` 24 GB, `verify` 2 GB, `release` 5 GB). Only `target/release`
(installers, release binaries), `target/release-artifacts` (SHA-256 sums),
`target/native-build` (helper source trees, ~1 GB — the corresponding-source input) and
`target/corresponding-source` hold anything not reproducible by a rebuild. Everything else in
`target/` can be deleted at any time:

```powershell
Remove-Item -Recurse -Force target\debug, target\integ, target\verify   # or: cargo clean -p <crate>
```

The committed repository is ~33 MB; `native/`, `tools/`, `vendor/`, `node_modules/` and `target/`
are all ignored.
