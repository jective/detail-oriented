# DetailOriented Pro — UI contract for design sessions

This document is the contract a visual/interaction designer works against. It describes what
the interface must contain, what every element must communicate, and the rules it may not
break. It does **not** prescribe the look: typography, colour, spacing, iconography and motion
are open, within the constraints in §8. Anything marked **MUST** is a product requirement from
the engineering brief and is enforced by tests; **SHOULD** is strong guidance; everything else
is the designer's call.

The current implementation (React 19, Radix primitives, Lucide icons, Tailwind 4 tokens) is
in `src/`; screenshots of it running against the real backend are in `docs/dev/screenshots/`.
Use them as the baseline to depart from, not as the target.

---

## 1. Product in one paragraph

A professional, offline desktop app (Windows and macOS) that compresses and converts images
with **explicit contracts about what is lost**. The audience is photographers, designers,
print professionals, archivists and developers. Its differentiators are trustworthy previews
(the app never shows an estimate as a fact), verified lossless modes, measured quality
(SSIMULACRA2, Butteraugli, PSNR), fine-grained codec controls that map to real encoder
fields, and batch processing that cannot destroy originals. The tone is calm, precise,
restrained, and honest to the point of pedantry: every number says what it is and where it
came from.

## 2. Window and layout

- Desktop window, default 1440×900, minimum 900×600, high-DPI aware.
- Three resizable panels: **Queue** (left, ~300 px), **Viewer** (centre, flexible),
  **Export settings** (right, ~360 px). Sizes persist.
- Below ~1100 px width the three become **tabs or drawers**. The primary **Export…** action
  and the preview-fidelity control **MUST remain visible** in every layout.
- Persistent **header bar** (brand, global actions, theme, Export…) and **status bar**
  (queue totals, canvas path, IPC mode + version).
- Light and dark themes; **system default** with a manual override. Reduced-motion honoured.

## 3. Screens and regions (inventory)

### 3.1 Queue panel

Elements: add-files, add-folder (scan options: recurse, follow symlinks — default off),
filter text field, sort chips (name / size / status / savings) with direction, Filters
popover (status, source format), selection count + Clear, virtualised list (10 000 rows),
context menu (remove, reveal in file manager, reset overrides, retry failed, re-inspect),
scan progress banner (examined / duplicates skipped / errors, Cancel), footer note about
thumbnails.

Row anatomy: thumbnail (lazy; only for visible rows), file name, path (muted), source size,
format + dimensions once inspected, output size and **saving (may be negative)** once
exported, status badge (Ready / Inspecting / Queued / Decoding / Processing / Encoding /
Verifying / Writing / Complete / Skipped / Canceled / Failed), error badge with message on
hover/focus. Unknown values render as an em dash, **never** as zero.

### 3.2 Viewer panel

Toolbar: comparison mode (Split / Side by side / Toggle / Loupe / Difference), zoom out /
zoom readout / zoom in, Fit / 100% / 200% presets (range Fit … 3200 %), pixel-grid toggle
(auto at ≥ 800 %), alpha background (checkerboard / black / white / custom), frame bar for
animations and pages (declared durations; "no declared duration" when absent), fullscreen.

**Approximation badge — MUST always be visible, one of four states:**
No preview · Preview pending (says approximate or exact) · **Approximate preview** ·
**Exact export preview**.

Comparison basis selector — **Compression only** vs **Total processing change**; the
explanation of which reference is in use lives behind an info affordance (§10).

Readouts under the canvas: output size as **exact bytes**, or **estimate** (basis note behind
disclosure), or **pending**; savings %; render time; "Preview exact export" action. Cache-key
and canvas-path details belong in the status bar or a disclosure, not inline.

Pixel inspector: three **separately labelled** rows — source sample (source precision),
output sample (output precision), display RGB — plus coordinates. Missing rows say why.

Difference mode: shows a measurement's map with its own legend (min / max / units /
amplification / colouring) — **never** a generic diff labelled as a metric.

HDR sources: an "SDR rendering of an HDR source" label on the canvas.

### 3.3 Export settings panel

Order top to bottom: Destination format (formats this build cannot write are listed,
disabled, with the reason; gated encoders show their gate) · Advanced toggle (Basic hides
advanced parameters but each section **counts what it hides**) · "Edit the selected items
only" toggle with **Mixed** markers when a multi-selection disagrees · **Change summary**
(effective contract chip, blocking errors, warnings, one chip per change category: geometry,
chroma, quantization, denoise, sharpening, bit depth, gamut, alpha, metadata, frames,
palette; each says whether it discards information) · codec parameter accordions · shared
sections: Loss contract & locks, Geometry, Colour, Metadata, Preprocessing, Protection masks.
Header: undo / redo (naming the step) and reset-all; each section has its own reset.

Parameter control anatomy (**MUST**): **visible at rest** — label, current value as an
editable number **and** slider where numeric, unit, and a glyph for "discards information"
where applicable. **Behind the info affordance** — range with its provenance ("probed from
this build" vs "documented"), default, engine mapping ("maps to `WebPConfig.quality`"), one-
sentence effect, interaction notes ("ignored when lossless"). The information must exist; it
must not be on screen by default (§10).

### 3.4 Dialogs (all modal, all keyboard-closable)

Export (output location, naming template with token help, collision policy, preflight report
with explicit overwrite list that must be confirmed, progress per item with stage names and
indeterminate bars where a codec offers no percentage, pause = "pauses between files",
cancel, retry failed, report export JSON/CSV) · Optimize to Target (max bytes and/or min
quality, work budget, result table: quality parameter, bytes, savings, scores, time, meets-
constraints; notes on non-monotonicity; "Apply these settings") · Metrics (scores with
direction, convention, extent — full image / crop / region / sampled — and engine version;
difference maps; alpha compositing background chooser) · Histograms (source / processed /
decoded output; each panel badged **source-referred** or **display-referred** with the
producing path; clipping counts) · Metadata inspector (dimensions, density, orientation,
precision, channels, alpha, format variant, ICC summary incl. "LittleCMS opened it", CICP,
chroma, frames/pages, file size, blocks found, policy outcome) · Presets (six built-ins +
user presets; validation messages when an engine is missing; import/export) · Projects
(save/load; reload report listing missing/changed files) · Capabilities (About › Codec
Capabilities: engines with version, licence, availability and reason; per-format contract
matrix; gates with constraint text; resource limits) · Help (keyboard shortcuts).

## 4. Vocabulary that MUST appear verbatim (or with an approved synonym)

Loss contracts (always shown in this order, with definitions available on hover/focus):

1. Original file preservation · 2. Reversible JPEG storage · 3. Decoded-sample lossless ·
2. Appearance optimisation · 5. Visually similar lossy.

Preview states: "Approximate preview", "Exact export preview", "Preview pending",
"No preview". Size qualifiers: "exact", "estimate", "pending".
Comparison bases: "Compression only", "Total processing change".
Metric directions: "higher is better" / "lower is better". Score extents: "full image",
"crop", "selected region", "sampled".
Never use: "lossless" for quality 100; "optimised" without saying what changed; "archival"
for any distance-based preset.

## 5. States every component needs

Empty (nothing selected / nothing queued / no preview / no measurement), loading with
determinate **and** indeterminate variants, error with a stable code + human message + optional
detail disclosure + optional suggestion, disabled-with-reason (never silently disabled), mixed
value (multi-selection), stale (result older than current settings), gated (feature exists but
is blocked by a named constraint), demo mode banner (when the UI runs without the native
backend).

## 6. Interaction rules

- Keyboard equivalents for **every** pointer interaction: pan (arrows), zoom (+ / − / 1 2 3),
  split divider (`[` `]`, Shift for larger steps), before/after toggle (Space), pixel
  inspector (I), pixel grid (G), exact preview (Ctrl+E), add files (Ctrl+O), select all
  (Ctrl+A), undo/redo (Ctrl+Z / Ctrl+Y), remove (Delete).
- Focus is always visible (≥ 2 px ring, ≥ 3:1 against adjacent colours). Tab order follows
  the visual order: header → queue → viewer → settings → status.
- Sliders: a drag is one undo step; the numeric field accepts typed values and clamps with a
  visible note, never silently.
- Destructive or irreversible actions (overwrite, delete originals is impossible by design)
  require an explicit confirmation that lists the affected files.
- Long operations show progress by stage; pausing states honestly that it pauses between
  files; cancel is immediate for queued work and cooperative for in-flight work.
- Nothing decodes the whole queue to draw it; thumbnails appear as rows come on screen.

## 7. Accessibility floor (WCAG 2.1 AA)

Text contrast ≥ 4.5:1 (current lowest 5.18:1), UI boundaries ≥ 3:1 (current lowest 3.41:1),
every control has an accessible name (Radix slider name must be on the **thumb**), all
dialogs are labelled and trap focus, live regions for scan/batch progress, reduced motion
disables non-essential animation, no information conveyed by colour alone (badges carry text),
minimum target 24×24 CSS px. Automated axe-core audit currently reports 0 violations across
both layouts and all nine dialogs; a redesign must keep that.

## 8. Design tokens (rename freely, keep the roles)

Roles the code binds to: `bg`, `panel`, `elev` (raised surface), `fg`, `fg-muted`,
`fg-subtle`, `border`, `border-strong`, `accent`, `accent-fg` (text on accent), `accent-text`
(accent used as text), `focus`, `ok`, `warn`, `err`, `track` (slider/progress track),
`selection`, `shadow`, `canvas-void` (area outside the image), durations `dur` / `dur-slow`
(0 under reduced motion), `font-sans`, `font-mono` (all byte counts, hashes, sample values,
engine mappings are monospace), `text-2xs` (11 px captions).

Current values (light / dark) for reference: bg `#f2f4f7` / `#14171c`, panel `#ffffff` /
`#1b1f26`, fg `#151a21` / `#e7ebf1`, accent `#0f5c8c` / `#4aa3dd`, ok `#1c6b3e` / `#63cd8e`,
warn `#8a5300` / `#e3b357`, err `#a52321` / `#f08a86`. Base font size 13 px, line-height 1.45.

Constraints on a new palette: the checkerboard and the canvas void must stay neutral (they are
a reference for judging image colour); the accent must not be an orange/red that competes
with the warn/err semantics; status colours must remain distinguishable under common colour-
vision deficiencies and are always paired with text.

## 9. Data the UI receives (shapes it must render)

All types are generated from Rust into `src/bindings/*.ts`. The ones that drive visible
elements: `CapabilityRegistry` (engines, formats, parameters with ranges/units/defaults/
mappings, limits), `ImageInfo` (inspector), `ExportSettings` and `EncodeParams` (tagged by
format), `ChangeSummary`, `PreviewResult` (fidelity, byte count variant, three display
buffers, cache key, notes, SDR-of-HDR flag), `MetricsResult` (scores with extent/convention/
direction, maps with legends, scope), `HistogramSet`, `TargetSearchResult` (candidates,
infeasible, notes), `ProgressEvent` (stage, fraction or indeterminate, seq), `ItemResult`
(bytes in/out, savings possibly negative, verification kind, engines with versions,
metadata changes), `PreflightReport` (issues by severity, overwrite list), `Preset`,
`Project` + `ProjectReloadReport`, `DoError` (code, message, detail, suggestion).

## 10. Copy budget (MUST — the current build violates this)

The current implementation explains everything inline; that is an order of magnitude too much
text for a professional tool and it must not survive a redesign.

- **At rest, a control shows: label, value, unit.** Nothing else. No sentence under a slider.
- **One line of copy per section header at most**, and only when the section is empty or in
  an error state.
- Explanations (effect, mapping, interactions, range provenance, caveats) live behind
  **progressive disclosure**: an info affordance on hover/focus/click, a "What is this?"
  popover, or an Explain toggle that is **off by default** and persists.
- Honesty markers stay visible but as **chips or glyphs with 1–3 words** ("Exact · 149,554 B",
  "Estimate", "Discards", "Mixed", "Gated"), never as paragraphs. The badge text in §4 is the
  whole badge.
- Notes returned by the backend (basis notes, contract notes, migration notes) are shown as a
  count with a disclosure ("3 notes"), expanded on demand, except blocking errors which show
  their one-line message inline.
- Empty states: one short line plus one action. No instructional paragraphs.
- Target: ≤ 25 words of static copy visible in the settings panel at rest; the change summary
  is chips plus a one-line effective-contract readout.

## 11. Identity — operation "get away from the default"

The audience is professional graphic designers; they judge tools by their typography and their
silence. The current build has the generic AI-tool look and must be replaced, not tuned:

**Avoid (these are the current defaults):** near-black slate panels (#14171c / #1b1f26) with a
single saturated blue accent (#4aa3dd / #0f5c8c); system/Inter/Segoe sans throughout; 6–8 px
rounded chips and pills on everything; a Lucide icon set at 16 px; an orange full-width banner;
paragraph explanations under controls; blue focus rings on blue accents; uniform 13 px text with
no typographic hierarchy.

**Require:** a deliberate typographic system (a display/UI face pairing with real hierarchy;
tabular numerals for every metric; a monospace only where bytes, hashes and sample values are
shown); a colour system built from the image-editing tradition (neutral, low-chroma surfaces
tuned so the image is the most saturated thing on screen; the accent reserved for the single
primary action and the selection), with the checkerboard and canvas surround kept as neutral
references; an icon language of your own or a set with character, consistently weighted;
materials and elevation used sparingly and consistently; motion that is functional and brief.
Two themes are required, but the light theme must be designed first and be the reference.

Deliver a one-paragraph statement of the identity ("this looks like …, not like …") before any
screen.

## 12. Out of scope for design

Codec behaviour, what is measured and how, which formats are available, and the wording of
error codes are engineering-owned. The designer may propose layout and copy changes to any
explanatory sentence, but the facts in §4 and §5 must survive.

## 13. Deliverables expected from a design session

1. Token sheet (light + dark) mapped to the roles in §8, with measured contrast per pair.
2. Component sheet covering §3 anatomy and §5 states (queue row, parameter control,
   approximation badge, change-summary chip, status badge, dialog frame, table row).
3. Three key screens at 1440×900 and one at 900×600 (tabs/drawers) in both themes.
4. Motion spec (durations map to `dur` / `dur-slow`; what is disabled under reduced motion).
5. A short rationale for any departure from §4 wording.
6. A copy audit: word count of static text visible at rest on each screen, against §10.
