# DetailOriented Pro — identity statement (design deliverable 1)

Status: proposal, awaiting sign-off. Derived from three external style references
("Atelier Paper" light, "Archive Compress" botanical/editorial, "ChromaPress Pro" dark amber).
Binding document is `UI-CONTRACT.md`. Where a reference conflicts with the contract, the
contract wins and the conflict is listed in §4 below.

## 1. Identity

**This looks like** the job ticket and proof sheet of a print atelier: warm unbleached paper
for the chrome, an inset neutral light-table for the image, hairline iron rules instead of
boxes, a serif nameplate over grotesk running text, and every number set in tabular figures
so columns line up down the panel. Structure is carried by rules, indentation and type
weight — not by fills, pills or shadows. There is exactly one filled control on screen at a
time (Export), and it is ink-black, not a colour.

**It does not look like** a dark analytics dashboard: no near-black slate panels, no saturated
blue accent, no rounded pill on every chip, no icon-plus-paragraph rows, no gradient, no glow,
no full-width coloured banner. It also does not look like the two darkroom/hardware references
that inspired parts of it — we take their density and their monospace discipline, not their
amber and not their knurled-metal skeuomorphism.

The most saturated thing on screen is always the photograph. Every surface is under ~4% chroma;
all remaining colour is spent on `ok` / `warn` / `err` and on the "discards information" glyph.

## 2. Type pairing

| Role                                                             | Face               | Licence     | Notes                                                                                                  |
| ---------------------------------------------------------------- | ------------------ | ----------- | ------------------------------------------------------------------------------------------------------ |
| Display: brand, dialog titles, panel headers                     | **Newsreader**     | SIL OFL 1.1 | Optical-size axis; set headers at 15–20 px, brand at 28 px, tight tracking. Editorial, not decorative. |
| UI: labels, values, body, buttons                                | **Archivo**        | SIL OFL 1.1 | Grotesk with real tabular figures (`tnum` on by default app-wide). Two weights only: 400 / 600.        |
| Dense parameter labels, table headers                            | **Archivo Narrow** | SIL OFL 1.1 | Same family, buys ~12% horizontal room in the 360 px settings panel.                                   |
| Mono: bytes, hashes, sample values, engine mappings, coordinates | **IBM Plex Mono**  | SIL OFL 1.1 | Tabular with slashed zero; distinct from Archivo so a byte count never reads as prose.                 |

Scale (light theme is the reference): 11 / 12 / 13 px UI (13 is the ceiling per the session
brief), 15 / 20 / 28 px Newsreader for headers and brand. Line-height 1.4 in panels, 1.5 in
disclosures. Hierarchy comes from face + weight + rule, never from size inflation.

Numerals: `font-variant-numeric: tabular-nums` globally; `slashed-zero` in mono.

## 3. Palette rationale

Three decisions, in order of consequence:

**a. The accent is ink, not a hue.** The contract (§8) forbids an accent that competes with
warn/err, which rules out the terracotta Export of reference 1 and the safety-amber Export of
reference 3. Rather than hunt for a "safe" hue, the primary action and the selection both use
warm iron ink (`#1f1c19` light / bone `#ece7dd` dark). Consequences: Export is a letterpress
block, selection is a 2 px ink left-rule plus a one-step paper shade, focus is a 2 px ink ring
with a 1 px paper offset. Zero chroma spent on chrome means the whole colour budget survives
for semantics and for the image. It is also the single strongest departure from the current
build, which is blue-on-blue.

**b. Warm paper for chrome, neutral grey for the stage.** The references are warm all the way
through; the contract requires the checkerboard and canvas surround to stay neutral because
they are the reference for judging image colour. So the window chrome is unbleached paper
(`#f7f5f0` bg, `#fffefb` panel) and the viewer stage is a neutral inset (`canvas-void`
`#8e8e8e`-family, checker `#ffffff`/`#e6e6e6`, both zero-chroma) with a hairline iron border.
The seam between warm chrome and neutral stage is intentional and reads as a light table set
into a paper desk.

**c. Semantics take the colour that the accent gave up.** `ok` verdigris `#2d5a4c` (lifted from
reference 2, where it was misused as the primary button), `warn` raw umber `#7a4f12`,
`err` oxide red `#96261f`, and `discards` uses the umber glyph rather than a fourth hue. All
four remain text-paired (§7), and no status is distinguishable by hue alone. Terracotta from
reference 1 is dropped entirely — it sits between warn and err and would blur both.

Dark theme is derived from the same tokens, not redesigned: paper → warm charcoal `#1c1a18`
(never pure black, per the darkroom reference), ink accent inverts to bone, verdigris/umber/
oxide lift ~18% lightness to hold 4.5:1. The stage stays neutral in both themes.

## 4. Where the references conflict with the contract

| Reference            | Conflict                                            | Resolution                                                                                                                                 |
| -------------------- | --------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| 1 "Atelier Paper"    | Terracotta primary button                           | Accent → ink (§3a)                                                                                                                         |
| 1                    | Change-summary chips read `geometry · -1.2%`        | Chips must state whether the category **discards information** (§3.3), not a size delta. Percentage moves to the readout under the canvas. |
| 1                    | Queue shows 5 rows at full height; 88 px thumbnails | ≥ 12 rows at 900 px → 28 px row, 24 px thumbnail, path on the same line, truncated middle                                                  |
| 1                    | Status bar shows app version + clock                | Must show queue totals, canvas path, **IPC mode + version** (§2). Clock removed.                                                           |
| 1                    | Checkerboard fills the whole viewer surround        | Checker only under image alpha; surround is `canvas-void`                                                                                  |
| 1                    | Warm-tinted canvas surround                         | Neutral stage (§3b)                                                                                                                        |
| 2 "Archive Compress" | Verdigris used as primary action                    | Verdigris → `ok`                                                                                                                           |
| 2                    | Deckled/torn borders, drop shadows on thumbnails    | Dropped; hairline rules only. Texture would fight the image.                                                                               |
| 2                    | `§` section marks as the only section marker        | Kept as a muted mono prefix on section headers, but sections also carry a rule and a reset control                                         |
| 3 "ChromaPress Pro"  | Safety-amber primary; phosphor-green micro-badges   | Both dropped (amber collides with warn, phosphor green with ok)                                                                            |
| 3                    | Knurled switches, hardware skeuomorphism            | Dropped                                                                                                                                    |
| 3                    | Pixel inspector shows one unlabelled sample block   | Three **separately labelled** rows: source / output / display, with precision (§3.2)                                                       |
| 3                    | Accordion labels are placeholder nonsense           | n/a — mockup artefact                                                                                                                      |

## 5. Icon language

Own set: 40 glyphs, 16 px box, 1.25 px hairline stroke matched to the rule weight, square caps,
no rounded terminals, no filled shapes except the four preview-badge states which are
deliberately solid so they read at a glance. Until the set is drawn, engineering may stand in
**Phosphor Thin** (MIT) — closest weight, and swapping it later is a one-line import change.
Lucide is out (§11).

## 6. Two contract findings from building the screens

**a. UI boundaries at 3:1 force two border tokens.** §7 sets a 3:1 floor for UI boundaries. A
single delicate hairline cannot meet it: the paper-toned rule the references use measures
1.47:1 on panel. So the system ships `border-strong` (`#847d72`, **4.03:1** on panel) on every
control edge — field, button, chip, numeric input, slider track — and keeps `border`
(`#d9d3c8`) for decorative separators that are not component boundaries. Measured pairs are on
the token artboard; lowest text pair 4.50:1, lowest boundary pair 3.00:1.

**b. §10's 25-word settings budget cannot be met as literally worded.** The settings panel at
rest now measures **68 words**, and only about six of them are explanatory. The rest are
mandated: the five loss-contract names are 13 words (§4 requires them verbatim, in order), the
eleven change-summary categories with their keeps/discards verdict are ~24 more (§3.3), and the
remainder are labels, values and units that §10 explicitly permits. Proposed rewording, facts
untouched: _"≤ 25 words of static copy that is not a label, value, unit, or a term §4 requires
verbatim."_ Against that reading the panel is at roughly 6.

## 7. Open question for sign-off

The ink accent (§3a) is the load-bearing choice. The alternative that keeps a chromatic accent
is oxidised teal `#1f4f47` for the primary action, which then forces `ok` off green and onto a
glyph-plus-ink treatment. Ink is the recommendation: it is more restrained, it is further from
the current build, and it leaves the semantic palette untouched.

## 8. Owner corrections and what shipped (2026-09-08)

The owner reviewed the canvas against the "Atelier Paper" reference and superseded four of
the proposals above. The working UI in `src/` follows the corrected version:

| Proposal above                                                  | Superseded by                                                                                                                                                                                                                                                |
| --------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| §4: 28 px queue rows, 24 px thumbnails, path on the same line   | 56 px rows, 36 px thumbnails, file name above a muted path, size and a compact status badge aligned right. Format, dimensions and output size live in the queue's **Details** disclosure for the selected item.                                              |
| §2: Archivo Narrow condensed labels; tracked uppercase eyebrows | 13 px sentence-case labels in the platform grotesk, 11–12 px secondary metadata, no tracked capitals. Newsreader survives for the wordmark and dialog titles only.                                                                                           |
| §1: hairline outlines on every chip and control edge            | Chips are plain text (no fill, no outline); structure is spacing and alignment first, hairline rules second. Control edges (fields, buttons, segmented groups, the switch) keep `border-strong` for the 3:1 boundary floor.                                  |
| §3a: ink fills for active and selected states                   | Pale paper fill (`selection`) plus a 1 px `border-strong` ring or a 2 px ink rule. Ink is spent on **Export**, the slider fill and thumb, the exact-preview badge and the focus ring — nothing else.                                                         |
| Session brief: "≥ 8 controls without scrolling"                 | Withdrawn. The panel shows primary controls only; everything else is a collapsed section whose header carries a count or the current value.                                                                                                                  |
| §6b: reword the copy budget                                     | Withdrawn. `src/copy-budget.test.tsx` reports **two** figures per region: explanatory prose (the § 10 budget) and every visible word. Measured at rest with an exact preview on screen: settings 2 prose / 57 visible, viewer readouts 0 / 15, queue 1 / 39. |

Still open from this document: the icon set (Lucide remains, drawn at 1.6 px stroke and
15 px; the own hairline set in §5 is not drawn) and the ink-versus-teal question in §7 (ink
shipped). The Export button is ink rather than the reference's terracotta because contract §8
forbids an orange/red accent that competes with warn/err.
