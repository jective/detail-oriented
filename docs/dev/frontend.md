# Frontend architecture (Workstream D)

React 19 + TypeScript 5.9 (strict, `exactOptionalPropertyTypes`, `noUncheckedIndexedAccess`),
Vite 7, Tailwind 4, Radix primitives, Zustand 5, `@tanstack/react-virtual`,
`react-resizable-panels` 4, `lucide-react` plus original SVG icons in `src/icons`.

## Layer map

```
main.tsx
└── App.tsx                     picks the IPC client (real ⇄ fake) via IpcProvider
    └── components/layout/AppShell.tsx
        ├── HeaderBar           identity, demo warning, dialog launchers, Export…
        ├── Group (panels)      queue │ viewer │ settings, resizable + persisted
        │   ├── queue/QueuePanel        virtualised list, filters, drop target
        │   ├── viewer/ViewerPanel      comparison canvas, frame bar, inspector
        │   └── settings/SettingsPanel  format, codec accordion, sections, validation
        ├── StatusBar           counts, scan/preview/job state, canvas path, IPC mode
        ├── NoticeStack         DoError toasts (code, message, suggestion, detail)
        └── dialogs/*           help, capabilities, presets, projects, export,
                                optimize, metrics, metadata, histograms
```

Below `COMPACT_BREAKPOINT` (1100 px) the three panels become a tab set. The export action
stays in the header in both layouts — the brief permits a narrow window to hide panels, never
to hide export.

## State

Ten Zustand stores, each owning one concern. React components read them with selectors;
code outside the tree (store actions, the shortcut handler) reaches IPC through
`store/ipc-binding.ts`, which `AppShell` binds on mount and clears on unmount.

| Store            | Owns                                                                                   |
| ---------------- | -------------------------------------------------------------------------------------- |
| `app-store`      | theme, motion, Basic/Advanced, panel layout, capability registry, open dialog, notices |
| `queue-store`    | items, per-item runtime, selection, sort, filter, scan state, thumbnail cache          |
| `settings-store` | batch default, per-item overrides, masks, validation, undo/redo (via `history.ts`)     |
| `preview-store`  | preview scheduling, stale-result suppression, the approximation badge                  |
| `viewer-store`   | comparison mode, zoom, pan, split, frame, alpha background, inspector, mask tool       |
| `metrics-store`  | metric selection and results; a second store for Optimize-to-Target                    |
| `batch-store`    | output settings, preflight, job progress, pause/cancel/retry, reports                  |
| `library-store`  | presets and projects                                                                   |
| `history.ts`     | the undo/redo middleware `settings-store` is built on                                  |
| `ipc-binding.ts` | the module-level `IpcClient` for stores                                                |

### Undo/redo

`withHistory` tracks a _slice_ (`{ base, overrides, masks }`) rather than the whole store, so
undoing a parameter change never rewinds a selection or a viewer position. Same-labelled
changes inside 450 ms coalesce, so a slider drag is one step; `transact(label, fn)` groups a
multi-write action (a section reset, a format switch) into one; `withoutHistory` applies
project hydration invisibly. All of this is asserted in `src/store/history.test.ts`.

## The IPC seam

`IpcClient` (`src/ipc/client.ts`) extends `typeof ipc` — the real command object — so a test
double cannot drift from production signatures. Two implementations:

- **`RealIpc`** (`src/ipc/real-ipc.ts`) — Tauri `invoke`/`listen`, webview drag-drop, and the
  `do-artifact://` resolver. Selected when `window.__TAURI_INTERNALS__` exists.
- **`FakeIpc`** (`src/ipc/fake/*`) — a labelled test double for `pnpm dev` in a browser and for
  vitest. It compresses nothing. While it is active the header shows a permanent
  **“Demo data — no real encoding”** badge and the status bar reads `demo IPC`.

Command names live in one place (`src/ipc/commands.ts::COMMAND_NAMES`) and
`src/ipc/commands.test.ts` reads `src-tauri/src/commands/mod.rs` from disk and asserts the two
lists are equal, so neither side can add a command alone.

Every method on the command surface is now a Tauri command; the only client-level members are
`listen`, `onDragDrop`, `artifacts` and `isReal`. Two entries changed on 2026-09-08:

- **`pickSourceFolders` used to be a client-level directory picker** built on
  `@tauri-apps/plugin-dialog`, because no Rust command existed. `pick_source_folders` exists
  now, so `RealIpc` just inherits it from `ipc`. The difference is not cosmetic: the command
  registers each folder as a scan root in the backend and returns **handles**, so no filesystem
  path crosses into the page at all. `FakeIpc` answers with two opaque demo handles rather than
  plausible-looking directories, for the same reason.
- **`histograms` used to be declared optional** on `ipc` so a backend command could land before
  its double did. `FakeIpc.histograms` exists now — it counts the double's own synthetic blocks
  and labels every `interpretation` string as demo data — so the entry moved into the required
  surface and `optionalCommands` is gone. `commands.test.ts` asserts that nothing on the surface
  is optional again, because an optional member is a hole through which the double can stop
  matching production.

### Running it

|         | Command                              | Client                                     |
| ------- | ------------------------------------ | ------------------------------------------ |
| Browser | `pnpm dev` → <http://localhost:1420> | `FakeIpc` (labelled)                       |
| Desktop | `pnpm tauri dev`                     | `RealIpc`                                  |
| Tests   | `pnpm test`                          | `FakeIpc`, explicitly constructed per test |

## Honesty rules the UI enforces

- **Byte counts.** A `ByteCount` renders as `exact`, as an `estimate` with the basis note the
  backend supplied, or as `pending`. Nothing invents a size for an incomplete artifact.
- **Approximation.** `approximationBadge()` has four states (none / pending / approximate /
  exact) and the viewer shows one of them at all times.
- **Metrics.** The measure button is disabled unless the viewer holds an _exact_ preview, and
  says why. Every score is printed with its engine, version, direction, extent and
  preprocessing convention.
- **Comparison basis.** “Compression only” and “Total processing change” are named on screen
  with the reference each uses.
- **Progress.** Only backend `seq`-ordered events move a bar; a stage that reports no
  percentage renders an indeterminate bar announced as such. Pause is always described as
  “pauses between files”.
- **Capability gating.** Destination formats this build cannot write are listed but disabled,
  carrying the registry's own reason; a gated encoder shows its gate text.
- **Unknowns.** `lib/format.ts` renders unknown values as an em dash, never as `0`.

## Measured queue performance

`src/components/queue/QueuePanel.test.tsx`, 10,000 synthetic items, jsdom + Node 24 on the
development machine (12 logical CPUs). Reproduce with:

```
npx vitest run src/components/queue/QueuePanel.test.tsx --reporter=verbose
```

and read the `[queue-perf]` line.

| Measurement                        | Result                                |
| ---------------------------------- | ------------------------------------- |
| Rows in the DOM with 10,000 queued | under 60 (viewport window + overscan) |
| Mount, 100 items                   | ~123 ms                               |
| Mount, 10,000 items                | ~830 ms                               |
| Sort 10,000 by size                | ~1.5–2.5 ms                           |
| Filter 10,000 by substring         | ~3.6–6.6 ms                           |

**What these numbers do and do not say.** Sorting and filtering are pure functions over the
item array and stay in single-digit milliseconds at 10,000 items, so typing in the filter box
is interactive. The DOM is bounded by the viewport regardless of queue length — that is the
property virtualization actually buys, and it is asserted directly. Mount is _not_ constant:
`@tanstack/react-virtual` allocates one measurement record per item, so 100× the items costs
roughly 7× the mount time (the test asserts the ratio stays under 25×, i.e. far from the ~100×
that per-item DOM would imply). These are jsdom timings, which are considerably slower than a
real webview; treat them as a regression signal for the algorithm, not as a frame budget.

Thumbnails are requested only for rows that scroll into view, cached by `id@edge`, and a
failure is cached too so a fast scroll cannot re-request the same broken row forever.

## Accessibility

- Every control has a visible label or an explicit `aria-label`; icon-only buttons take their
  accessible name from the same string as their tooltip.
- Focus is never removed, only restyled (`:focus-visible`).
- `data-motion="reduced"` on `<html>` zeroes `--do-dur`/`--do-dur-slow`, which every transition
  in the app is authored through, so one rule disables them all. Preference order:
  explicit user choice, else `prefers-reduced-motion`.
- Theme: explicit choice stamps `data-theme`; “system” leaves it off so `prefers-color-scheme`
  decides. The dark palette is declared twice (media query and explicit selector) and
  `tokens.test.ts` asserts the two blocks are identical.
- Live regions: scan progress, batch progress and the notice stack are `aria-live="polite"`.
  Notices are dismissed by the user, never on a timer — an error that vanishes before it is
  read is not a report.

### Automated audit (axe-core)

`src/a11y.test.tsx` runs `axe-core` 4.13.0 (exact-pinned dev dependency) over the three-panel
layout, the compact tab layout, the populated viewer and all nine dialogs — 13 tests, **0
violations** against the `wcag2a`, `wcag2aa`, `wcag21a` and `wcag21aa` rule sets.

Two things about that number, so it is not over-read:

- **The audit is proved able to fail.** The first test in the file renders an unnamed
  `role="slider"` and asserts axe reports `aria-input-field-name`. That was not hypothetical:
  Radix puts `role="slider"` on the slider **Thumb**, not on `Root`, so `SliderField`'s
  `aria-label` was naming a plain `<span>` and the quality/method sliders reached the tab order
  with **no accessible name at all** — measured in the running window with the DevTools
  Accessibility domain as `role=slider name=""`, and fixed by naming the Thumb.
- **`color-contrast` cannot run under jsdom** (axe composites rendered colours, which needs a
  canvas), so it is disabled explicitly rather than skipped silently. Contrast is measured
  instead by the table below, which is computed from the stylesheet and enforced as a test.

### Measured contrast

Generated by `contrastTable()` in `src/styles/tokens.test.ts`, which also fails the build if
any pair drops below its threshold (4.5:1 text, 3:1 UI boundary). Palette: "Atelier Paper"
(docs/design/IDENTITY.md), measured 2026-09-08. Lowest text pair 5.19:1 (`err` on `selection`,
dark); lowest boundary pair 3.06:1 (`border-strong` on `selection`, dark).

| Pair                           | Usage                                         | Required | Light   | Dark    |
| ------------------------------ | --------------------------------------------- | -------- | ------- | ------- |
| `fg` on `bg`                   | app background text (viewer bars)             | 4.5:1    | 15.56:1 | 14.08:1 |
| `fg` on `panel`                | panel body text, queue rows, tables           | 4.5:1    | 16.81:1 | 13.01:1 |
| `fg` on `elev`                 | inputs, hovered rows, scan banner             | 4.5:1    | 14.91:1 | 12.03:1 |
| `fg` on `selection`            | selected queue rows, selected segments        | 4.5:1    | 14.13:1 | 10.78:1 |
| `fg-muted` on `panel`          | units, paths, secondary labels                | 4.5:1    | 7.28:1  | 6.36:1  |
| `fg-muted` on `bg`             | status bar text                               | 4.5:1    | 6.74:1  | 6.88:1  |
| `fg-muted` on `elev`           | hints inside raised rows                      | 4.5:1    | 6.46:1  | 5.88:1  |
| `fg-muted` on `selection`      | path under a selected file name               | 4.5:1    | 6.12:1  | 5.27:1  |
| `fg-subtle` on `panel`         | mono readouts, timestamps                     | 4.5:1    | 5.79:1  | 5.22:1  |
| `fg-subtle` on `bg`            | status bar mono readouts                      | 4.5:1    | 5.36:1  | 5.65:1  |
| `accent-fg` on `accent`        | Export button label, exact-preview badge      | 4.5:1    | 13.78:1 | 14.08:1 |
| `accent-text` on `panel`       | links, pressed icon buttons                   | 4.5:1    | 14.89:1 | 13.01:1 |
| `accent-text` on `bg`          | accent text on the app background             | 4.5:1    | 13.78:1 | 14.08:1 |
| `ok` on `panel`                | negative savings, Complete status, Exact chip | 4.5:1    | 7.77:1  | 7.09:1  |
| `warn` on `panel`              | Approximate preview badge, Discards glyph     | 4.5:1    | 7.05:1  | 6.86:1  |
| `err` on `panel`               | Failed status, blocking errors                | 4.5:1    | 8.03:1  | 6.26:1  |
| `ok` on `bg`                   | savings in the viewer readout bar             | 4.5:1    | 7.20:1  | 7.68:1  |
| `warn` on `bg`                 | approximation badge over the stage bars       | 4.5:1    | 6.52:1  | 7.42:1  |
| `err` on `bg`                  | errors in the viewer                          | 4.5:1    | 7.43:1  | 6.78:1  |
| `ok` on `selection`            | savings on a selected queue row               | 4.5:1    | 6.53:1  | 5.88:1  |
| `warn` on `selection`          | Skipped status on a selected row              | 4.5:1    | 5.92:1  | 5.68:1  |
| `err` on `selection`           | Failed status on a selected row               | 4.5:1    | 6.74:1  | 5.19:1  |
| `border-strong` on `panel`     | input/button borders, control edges           | 3:1      | 4.04:1  | 3.69:1  |
| `border-strong` on `elev`      | borders on raised surfaces                    | 3:1      | 3.58:1  | 3.42:1  |
| `border-strong` on `bg`        | control edges on the app background           | 3:1      | 3.74:1  | 4.00:1  |
| `border-strong` on `selection` | selected segment ring                         | 3:1      | 3.39:1  | 3.06:1  |
| `focus` on `panel`             | focus ring on panels                          | 3:1      | 16.81:1 | 13.01:1 |
| `focus` on `bg`                | focus ring on the app background              | 3:1      | 15.56:1 | 14.08:1 |
| `focus` on `elev`              | focus ring on inputs                          | 3:1      | 14.91:1 | 12.03:1 |
| `accent` on `panel`            | slider fill and thumb, checked switch         | 3:1      | 14.89:1 | 13.01:1 |
| `accent` on `selection`        | selection rule on a selected row              | 3:1      | 12.51:1 | 10.78:1 |

## Verified inside Tauri

Everything in this section was observed in the **real desktop window** talking to the **real
Rust backend** on 2026-09-08 — status bar `native IPC · v0.1.0`, capability probe reporting
**16 engines, 16 available, 18 formats**. It is separate from the vitest section below, which
only ever sees `FakeIpc`.

### How it was driven, and what that does and does not prove

```pwsh
pwsh scripts/stage-sidecar.ps1 -Profile debug
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS='--remote-debugging-port=9222'
target\debug\detail-oriented.exe          # loads the port-1420 dev server
```

`cargo tauri dev` was tried first and **failed**: port 1420 was already held by another
session's Vite server (`Error: Port 1420 is already in use`), and `beforeDevCommand` aborts the
whole run. Reusing the running dev server and launching the built exe is the documented
equivalent (`docs/dev/running.md` § 1, form 3b) and is what produced everything below.

Interaction went through the page, over the WebView2 DevTools protocol:

- **Commands** through `window.__TAURI_INTERNALS__.invoke` — the same channel the buttons use.
- **UI** by calling `.click()` / `.focus()` on the app's own DOM nodes and by setting inputs
  through React's value setter plus a `blur` (the number fields commit on blur or Enter).
- **Keyboard** through `Input.dispatchKeyEvent`, which delivers a _trusted_ key event **to the
  page only**. That matters twice: it is what makes `:focus-visible` and native Tab traversal
  behave as they do for a real user, and it puts nothing into the operating system's input
  queue, so nothing could reach another window on this shared desktop. **No synthetic desktop
  mouse or keyboard input was used at any point.**
- **Window size** through `SetWindowPos` (a window-management call, not input), because the
  webview is not granted `core:window:allow-set-size`.
- **Screenshots** with `PrintWindow` + `PW_RENDERFULLCONTENT` against the window handle, so the
  capture is of the window itself rather than of whatever is on top of it.

What this does **not** cover: real pointer gestures, native drag-and-drop, and the five native
modal dialogs (`pick_sources`, `pick_source_folders`, `pick_output_folder`, `preset_import`,
`batch_report`), which no automated caller can answer. The queue was populated with
`add_dropped_paths` instead, which is the same authorisation path a drop takes.

### What was verified

| Thing                              | Result                                                                                                                                                                                                                                                                                              | Screenshot                                                                                                        |
| ---------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------- |
| The corpus in the queue            | `add_dropped_paths` on `fixtures/generated` → **82 items, 29.9 MiB**, 18 rows in the DOM (virtualised). Real thumbnails from `http://do-artifact.localhost/…` for APNG, animated GIF/WebP, AVIF 8/10-bit, HEIC, BMP, CMYK JPEG…; every `<img>` checked for `naturalWidth > 0`, none failed to load. | `real-dark-queue-corpus-82.png`                                                                                   |
| Dark theme                         | Explicit `data-theme="dark"`, full three-panel layout                                                                                                                                                                                                                                               | `real-dark-queue-corpus-82.png`                                                                                   |
| Light theme                        | Theme button cycles `system → light`, `data-theme="light"`; same screen, same numbers                                                                                                                                                                                                               | `real-light-exact-preview.png`                                                                                    |
| Approximate preview badge          | `photo_synthetic_q92_420.jpg` (286 269 B) → WebP q78: **"Approximate preview"**, `Estimated output size: 146 KiB · −47.8%`, basis note "the export settings were applied unchanged, but the byte count is still reported as an estimate", rendered in 567 ms                                        | `real-dark-approximate-preview.png`                                                                               |
| Exact preview badge                | Same item after "Preview exact export": **"Exact export preview"**, `Output size: 146 KiB · −47.8%` / **149 554 bytes**, "Measured from the complete encoded artifact with metadata muxed, then decoded for display", 420 ms, cache key `22ccf375878fb695b1540866…`                                 | `exact-preview.png`, `real-light-exact-preview.png`                                                               |
| Histograms, source-referred        | All three panels badged **source-referred**, `786 432` pixels (= 1024 × 768), real per-channel clipping (source R 3 / 5 925, decoded output R 8 / 5 509), and the backend's own interpretation string "source-referred samples at their own precision and colour space" printed on each panel       | `real-dark-histograms-source-referred.png`                                                                        |
| Metadata inspector, tagged sRGB    | `srgb_tagged.jpg`: baseline JPEG 8-bit 3-component 4:2:0 1-scan, BLAKE3 `423727b7…`, **ICC profile 588 B, RGB, mntr, v4.4, "LittleCMS opened it"**, one metadata block, and the destination-carriage table for WebP                                                                                 | `real-dark-metadata-srgb-tagged.png`                                                                              |
| Metadata inspector, `orient_6.jpg` | 100 × 160 px, 4:4:4, EXIF block **26 B**, digest `21287907…`. Orientation reads **"not tagged"** with the backend's explanation that the tag is read at decode time, not during a header-only inspection — an honest report of a real backend gap, handed off (see below)                           | `real-dark-metadata-orient-6.png`                                                                                 |
| About › Codec capabilities         | Tabs `Engines (16)` / `Formats (18)` / `Parameters (13)` / `Limits`; every engine **available** with its probed version, licence and the path it loaded from. **Jpegli** (`cjpegli.exe`, commit `031a0077…`) and the **libheif helpers** (`heif-enc`, x265 + libde265, 1.23.4) are both present     | `real-dark-capabilities-engines.png`, `real-dark-capabilities-heic-jpegli.png`, `real-dark-capabilities-heic.png` |
| Optimize to target, real search    | `photo_synthetic_1024x768.png` (1.17 MiB) → JPEG, byte budget **60 000**: **feasible at quality 65, 48 960 bytes**, 8 complete encodes in 3 126 ms, q75 = 71.2 KiB rejected. The dialog printed the search's own non-monotonicity note and "every row is a complete encode… byte counts are exact"  | `optimize-to-target.png`                                                                                          |
| Small window (900 × 600)           | Inner 884 × 561. Panels collapse to a `Queue / Viewer / Settings` tab set, **`Export…` stays in the header** (its rectangle measured inside the viewport), status bar intact, comparison canvas 874 × 192 at "Fit 23 %"                                                                             | `real-dark-small-window-900x600-tabs.png`                                                                         |
| Keyboard navigation                | 42 Tab stops walked with real key events; every one reported `:focus-visible = true` and a **2 px `rgb(120, 192, 240)` outline** (the `--do-focus` token). Order below                                                                                                                              | `real-dark-keyboard-focus-export.png`                                                                             |
| Difference mode with no map        | Honest fallback: "No difference map has been computed… The output image is shown meanwhile; a generic absolute difference is never labelled as a perceptual map"                                                                                                                                    | `real-dark-difference-mode-no-map.png`                                                                            |

### The tab order that was observed

One pass from the start of the document. Every stop had a visible focus ring.

1. Header dialog launchers: Metadata inspector → Histograms → Measured comparison → Optimize to
   target → Presets → Projects → About · Codec capabilities → Keyboard shortcuts (F1) → Theme →
   Animation → **Export…**
2. Queue panel: Add files (Ctrl+O) → Add folders and scan them → Clear the queue → filter box →
   sort radio group (Name / Size / Status / Savings, one stop) → sort direction → Filters →
   Clear (only present while a filter is active)
3. `Resize the queue panel` separator — focusable and named, so the layout is keyboard-adjustable
4. Viewer: comparison-mode radio group → Zoom out → Zoom in → zoom-preset radio group → Pixel
   grid → Pixel inspector → Alpha background → comparison-basis radio group → Preview exact
   export
5. `Resize the settings panel` separator
6. Settings: Undo (labelled with what it will undo, e.g. "Undo: Switch destination to JPEG") →
   Reset every section → Destination format → Advanced parameters → Edit the selected items only
   → then each accordion section header, its reset button, and that section's own controls

Radio groups take **one** tab stop and are traversed with the arrow keys, which is why the stop
count is lower than the number of buttons on screen.

### What could **not** be verified through the UI, and why

1. **No metric score and no Butteraugli difference map.** `metrics_request` cannot be serviced
   from the webview in this build: the `MetricsBuffers` handles the page can supply are
   artifact-registry tokens for PNG copies, while `do_metrics::image::load` wants raw blocks at
   scratch-relative paths — and `Publisher::display` deletes the raw block after converting it.
   The frontend now sends `buffers` (it sent none before, which failed earlier with
   `protocol_error`), and the run gets one step further before failing with
   `io — could not read the pixel buffer …\<handle>`. Precise write-up and two suggested fixes:
   `docs/dev/handoffs.md` § "D2 → backend". The metric engines themselves are fine — ⟨F⟩'s
   `cargo test -p detail-oriented --test real_worker_paths` scores through a real worker when
   the caller supplies scratch handles.
2. **No native dialog, drag-and-drop gesture or pointer interaction** — see above.
3. **No export was run from the UI** in this pass; `docs/dev/running.md` § 2.3 covers a real
   `batch_start` through the same command channel.
4. **Contrast was not measured on the rendered window.** axe-core's `color-contrast` rule needs
   a canvas and cannot run in jsdom either; the numbers in § "Measured contrast" above are computed
   from the token definitions in `index.css` and are enforced by `src/styles/tokens.test.ts`.

### Defects this pass found and fixed in `src/`

| Symptom in the real app                                                                                                                                                    | Cause                                                                                                                                                                           | Fix                                                                                                                                               |
| -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Every approximate preview of an image under 1600 px failed**: `incompatible_parameters — the requested size 1600×1200 is larger than the source 1024×768`                | The store sent `max_edge: 1600` unconditionally; `do_pipeline::preview` turns `max_edge` into `ResizeMode::LongEdge` with `allow_upscale = false`, so it is a target, not a cap | `approximateMaxEdge()` in `src/store/preview-store.ts` sends it only when the inspected source is genuinely larger. Backend root cause handed off |
| **Selecting a file never inspected it**, so the viewer's source-pixel readout, the print-size readout and the frame bar stayed at "—" until the metadata dialog was opened | Nothing on the selection path called `inspect_item` — only the metadata dialog and the row context menu did                                                                     | `ViewerPanel` inspects the selected item once (ref-guarded so a failure is not retried on every queue update)                                     |
| **Every measurement failed** with `protocol_error — MetricsRequest::buffers is None`                                                                                       | `MetricsRequest::buffers` was added after the store was written; nothing filled it                                                                                              | `src/store/metrics-store.ts` builds it from the `PreviewResult`, with `sdr_path` restated and `region_rect` resolved from the protection mask     |
| **The comparison canvas collapsed to 55 px at 900 × 600** ("Fit" computed 4 %)                                                                                             | The readouts below the canvas are `shrink-0` and about 230 px tall in one column, so they starved a `flex-1` canvas                                                             | Canvas floor `min-h-48`, readouts capped at 40 % of the panel and scrolled. Measured after: canvas 192 px, "Fit 23 %"                             |
| **The byte budget silently loosened**: typing 60 000 became 60 416                                                                                                         | `NumberInput` rounds a committed value to the nearest `step`, and the field passed `step={1024}` — rounding a _maximum_ up can only be wrong                                    | `step={1}` on the byte budget in `OptimizeDialog`. Verified live: readout `58.6 KiB · 60,000 bytes`                                               |
| **The quality and method sliders had no accessible name at all** (measured: `role=slider name=""`)                                                                         | Radix puts `role="slider"` on the **Thumb**; `SliderField`'s `aria-label` was on `Root`, naming a plain `<span>`                                                                | The name moved to the Thumb. `src/a11y.test.tsx` pins it, and its first test proves the audit can fail                                            |

Also changed while in there, and honestly _not_ a defect: `SwitchField`, `CheckboxField` and
`OptionalNumberField` now state `aria-labelledby` alongside `<label htmlFor>`. Chromium does
compute a button's name from a `<label for>` (measured: `role=switch name="Advanced
parameters"` with the label alone), but HTML-AAM's algorithm for `button` does not list the
label, so the association is now explicit rather than relying on a browser courtesy.

## Copy budget

Measured by `src/copy-budget.test.tsx` against `FakeIpc` with one item selected and an exact
preview on screen, 2026-09-08, after the "Atelier Paper" pass. Two figures per region: the
explanatory prose UI contract § 10 budgets, and every visible word (labels, values, units,
chips and prose together), which the owner asked to be reported separately rather than
folded into the budget.

| Region          | Prose before § 10 pass | Prose now                   | Every visible word now |
| --------------- | ---------------------- | --------------------------- | ---------------------- |
| Settings panel  | 1,021                  | 2 ("3 changes · 2 discard") | 57                     |
| Viewer readouts | 155                    | 0                           | 15                     |
| Queue panel     | 23                     | 1 ("Details")               | 39                     |

The settings panel at rest shows: destination format, the Advanced and Selected-only
switches, the change summary (effective contract, one chip per category, an "N changes"
disclosure), the loss contract as a closed selector, and the first codec group's basic
parameters as label · value · unit · slider. Everything else is a collapsed section whose
header carries a count or the current value: the remaining codec groups ("+N advanced"),
Locks ("N locked"), Geometry (resize mode or output pixels), Colour (ICC action), Metadata
(policy), Preprocessing ("Off" or the active steps), Protection masks ("N regions"). The
Advanced switch counts what Basic hides in its accessible name ("20 advanced parameters
hidden" for WebP).

## Rendering

`detectCanvasPath()` reports `offscreen` when `createImageBitmap`/`OffscreenCanvas` exist and
`main-thread` otherwise; the status bar prints which one is live. Canvases are sized by
`prepareCanvas(canvas, cssW, cssH, dpr)` so one source pixel maps to one device pixel at 100 %
zoom, and `useDevicePixelRatio()` re-renders when the window moves between monitors of
different scale. Histograms prefer the backend's source-referred counts (`histograms`, keyed on the preview's
cache key); the page's own display-referred computation is the fallback for a stage the backend
cannot answer for, and it runs in a module worker when the runtime has one and on the main
thread otherwise. Each panel says which of the three produced its numbers, and prints the
backend's own interpretation string when it has one.

## Tradeoffs

- **Zustand over a reducer/context.** Ten small stores read by selectors avoid re-rendering the
  10,000-row queue when an unrelated slider moves. The cost is that stores are global; tests
  must call the `reset*Store()` helpers, which every store exports.
- **Slice-level undo instead of whole-store undo.** More code in `history.ts`, but undo means
  "undo my parameter change", not "undo everything I did".
- **Validation is debounced (250 ms) rather than per-keystroke.** A slider drag would otherwise
  fire a backend call per frame. The panel shows a "Revalidating…" badge while a call is in
  flight instead of showing a stale verdict as if it were current.
- **One bundle, no code splitting.** 831 kB raw / 255 kB gzip, which is fine for a local
  desktop webview loading from disk; splitting would add complexity for no user-visible gain.
  Revisit if the bundle passes ~1.5 MB.
- **`@types/node` is deliberately absent.** Two contract tests need to read repository files,
  so `src/test/node-shims.d.ts` declares only the three signatures they use. Pulling in the
  whole Node typing surface would let webview-hostile code compile.
- **jsdom shims.** `src/test/setup.ts` gives every element the same bounding box, which is what
  makes the virtualization test meaningful, but it also makes the panel group treat a click
  anywhere as landing in a separator hit target. One test therefore focuses a field directly
  rather than clicking it; the comment there says so.
- **`PRIMARY_QUALITY_KEY` lives in `src/settings/schema.ts`**, not in the fake IPC, because
  Optimize-to-Target (a production path) needs it. Nothing in `src/ipc/fake/**` is imported by
  production code.

## Testing

`pnpm test` — vitest + jsdom + @testing-library. 12 files, 160 tests:

| File                                               | Covers                                                                                     |
| -------------------------------------------------- | ------------------------------------------------------------------------------------------ |
| `src/ipc/commands.test.ts`                         | TS ⇄ Rust command-name equality, event-channel shape                                       |
| `src/store/history.test.ts`                        | undo/redo, coalescing, transactions, limits                                                |
| `src/store/queue-store.test.ts`                    | filter/sort purity, selection, scan events, dedup, IPC errors                              |
| `src/store/settings-store.test.ts`                 | overrides, mixed values, resets, migration, validation, masks                              |
| `src/store/batch-store.test.ts`                    | naming templates, overwrite gate, progress ordering                                        |
| `src/store/preview-store.test.ts`                  | stale suppression, approximation badge states                                              |
| `src/settings/schema.test.ts`                      | schema ⇄ params ⇄ docs coverage, defaults                                                  |
| `src/styles/tokens.test.ts`                        | CSS ⇄ token mirror, WCAG contrast in both themes                                           |
| `src/components/queue/QueuePanel.test.tsx`         | 10,000-item virtualization and timings                                                     |
| `src/App.test.tsx`                                 | shell, demo labelling, theme/motion, keyboard, compact layout, dialogs                     |
| `src/components/dialogs/HistogramsDialog.test.tsx` | the `histograms` command, source-referred vs display-referred labelling, stale-key refusal |
| `src/a11y.test.tsx`                                | axe-core over every screen and dialog, plus a self-check that the audit can fail           |

Everything runs against `FakeIpc`. **No test here says anything about native IPC, codec
behaviour or compression correctness** — the double compresses nothing. What _has_ been seen
against the real backend is in § "Verified inside Tauri" above.
