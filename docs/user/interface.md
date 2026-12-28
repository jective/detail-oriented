# The DetailOriented Pro interface

## The three panels

The window is a queue on the left, a viewer in the middle, and export settings on the right.
Drag the dividers to resize; the sizes are remembered between sessions. On a narrow window the
three become tabs, and the **Export…** button stays in the header either way.

### Queue (left)

Add files with the **+** button (Ctrl + O) or by dragging files and folders onto the window.
The folder button opens a picker with two options — scan sub-folders, and follow symbolic
links (off by default, because a link loop makes a scan run forever and links can point outside
the folder you chose).

Scans report as they go: files examined, duplicates skipped, errors encountered — and can be
cancelled at any point. What was found before you cancelled stays in the queue.

Each row shows the file name, its path, the source size, and once it has been inspected its
format and pixel dimensions. Once it has been exported the row also shows the output size and
the saving, **including a negative saving** when the output came out larger. A file with no
measured result shows an em dash, never a zero.

- Click to select, Ctrl/Cmd + click to add or remove, Shift + click for a range.
- Up/Down move the selection while the queue has focus; Shift extends it.
- Ctrl + A selects everything currently visible — that is, everything the filter lets through.
- Right-click for: remove, reveal in the file manager, reset per-item overrides, retry the
  failed items, inspect again.
- The filter box matches on name and path; the **Filters** popover adds status and source
  format. Sort by name, size, status or savings. Items with no measured saving always sort
  last, in both directions — an unknown saving must never look like the best or the worst.

Thumbnails are only requested for rows on screen. The queue is never decoded in bulk just to
draw a list.

### Viewer (middle)

Comparison modes:

| Mode             | What it does                                                                                    |
| ---------------- | ----------------------------------------------------------------------------------------------- |
| **Split**        | One image with a draggable divider. `[` and `]` nudge it; hold Shift for a bigger step.         |
| **Side by side** | Both images, panning and zooming together.                                                      |
| **Toggle**       | Before/after in the same place. Space switches. The only way to see small differences honestly. |
| **Loupe**        | A magnified circle follows the pointer.                                                         |
| **Difference**   | The difference map produced by a measurement, with its own legend and units.                    |

Zoom fits by default, goes to 100 % (one source pixel per device pixel) and up to 3200 %. At
800 % and above a pixel grid is drawn — press **G** to turn it off. Transparency sits on a
checkerboard by default; black, white and a custom colour are available, and which one is in
use is recorded with any measurement, because it changes the result.

Multi-frame and multi-page files get a frame bar with the frame durations the file declares.
A frame with no declared duration is labelled as such rather than being given a default.

#### Comparison basis — read this before trusting a comparison

Two things can be compared, and they answer different questions:

- **Compression only** — the decoded output against the _processed pre-encode reference_. Both
  sides already include your resizing, denoising and colour conversion, so what you see is
  what the encoder cost you.
- **Total processing change** — the decoded output against the _original_, mapped to the same
  geometry. Resizing, denoising, sharpening and colour conversion all count towards the
  difference as well as the encode.

The choice is always shown above the canvas, with a sentence saying which reference is in use.

#### Approximation status

The viewer never leaves you guessing what you are looking at. One of four badges is always on
screen:

| Badge                    | Meaning                                                                                                                                         |
| ------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| **No preview**           | Nothing is selected, or nothing has been rendered yet.                                                                                          |
| **Preview pending**      | A request is in flight. It says whether it is the quick approximation or the full exact encode.                                                 |
| **Approximate preview**  | A reduced-resolution or crop-only encode. Artefacts and byte counts differ from the export; the size shown is an explicitly qualified estimate. |
| **Exact export preview** | The complete output was encoded with these settings, metadata muxed, then decoded and displayed. The byte count is the real file size.          |

Press **Ctrl + E** to request the exact preview for the selected item. It takes exactly as long
as the encoder takes; nothing pretends otherwise.

The size readout carries the same qualification: an exact byte count for a complete artifact,
an estimate with the basis note that produced it, or **pending** — never an invented number.

#### Pixel inspector

Press **I** to toggle it. It reports, separately and labelled:

- the **source sample** values at the source's own precision,
- the **output sample** values at the output's precision,
- the **display RGB** the screen is showing.

These are three different things and are never merged into one number. When a preview does not
include a source-referred buffer for the reference, the source row says so — a display-referred
value is not offered as a substitute.

### Export settings (right)

**Destination format** at the top. Formats this installation cannot write are listed but not
selectable, each with the reason from the capability registry attached. A gated encoder shows
its gate. Switching format runs a migration in the backend and prints everything that was
carried across, changed or dropped.

**Basic / Advanced.** Basic mode hides advanced parameters but never hides _that they exist_ —
each section counts what it is holding back.

**Edit the selected items only.** Off, changes write the batch default that every item follows.
On, changes write per-item overrides for the current selection. When a multi-item selection
disagrees on a value the control shows a **Mixed** marker; editing it writes the new value to
every selected item.

Below the encoder parameters are the sections every format shares: loss contract and locks,
geometry, colour, metadata, preprocessing, and protection masks. Each has its own reset, and
the header has undo/redo (Ctrl + Z, Ctrl + Y) that names the step it would revert. A slider
drag is one undo step.

**Change summary.** Whenever an item is selected, the settings are validated against that
specific file and the result appears at the top of the panel: blocking errors, warnings, the
list of changes with the lossy ones marked, and the **effective contract**. If the backend had
to downgrade the contract you asked for, it says so and why.

## The dialogs

| Dialog                         | What it is for                                                                            |
| ------------------------------ | ----------------------------------------------------------------------------------------- |
| **Export…**                    | Where outputs go, what they are called, what would be overwritten, and the running batch. |
| **Optimize to target**         | Find settings meeting a byte budget, a measured quality floor, or both.                   |
| **Measured comparison**        | SSIMULACRA2, Butteraugli and PSNR, with difference maps.                                  |
| **Metadata inspector**         | What the source carries, and what these settings will do with it.                         |
| **Histograms**                 | Source, processed reference and decoded output.                                           |
| **Presets**                    | Save, apply, rename, delete, import and export named settings.                            |
| **Projects**                   | Save and reload a whole session.                                                          |
| **About › Codec capabilities** | What this installation can actually do.                                                   |
| **Keyboard shortcuts** (F1)    | The list below, generated from the handler itself.                                        |

### Export

Choose the whole queue or just the selection. Outputs go beside each source or into one folder
(optionally recreating the source folder structure). The naming template is validated as you
type — unknown tokens, characters Windows forbids, and templates that would produce a reserved
device name are all rejected before anything is written.

**Preflight** lists every planned output path, every blocking issue, and the exact list of
files an overwrite would replace. Overwrite mode will not start until you tick a confirmation
of that specific list.

While the batch runs you get per-item progress from the backend. A stage that cannot report a
percentage shows an indeterminate bar and is announced as such — no fake progress. **Pause**
is always labelled _“pauses between files”_: the file currently encoding will finish, because
codecs cannot stop mid-encode. Failed items can be retried, and a JSON or CSV report can be
written with per-file results, verification outcome and timings.

### Optimize to target

Set a maximum output size, a minimum measured quality, or both, plus a work budget (how many
candidate encodes, and how many seconds). Every candidate in the results table is a complete
encode that was actually measured, with its real byte count and its scores. If nothing met the
constraints within the budget, the dialog says so and shows what it tried — it does not hand
back the nearest miss as a success. The search can be cancelled at any time.

### Measured comparison

Metrics are only computed against an **exact** export preview; with an approximation on screen
the Measure button is disabled and explains why. Every score is reported with the engine and
version that produced it, whether higher or lower is better, the area analysed, and the
preprocessing convention used — a bare number is not a measurement. Scores describe _this image
at these settings_; they are not a universal ranking of codecs.

### Histograms

Three histograms: the source, the processed pre-encode reference, and the decoded output. Each
panel is badged with **which kind of histogram it is**, because the two kinds answer different
questions and must not be read as each other.

**Source-referred** is preferred and is what you normally see. Those counts come from the
backend, from the samples **as stored** — at their own precision, in their own colour space —
for exactly the preview currently on screen. The panel prints the backend's own description of
the space the counts live in, the pixels counted, and the clipping counts per channel. If the
settings change while the dialog is open, the request is refused rather than answered from a
different encode, and the dialog says so.

**Display-referred** is the fallback, computed in the page from the sRGB 8-bit buffer the viewer
is showing. It is used for a stage the backend cannot answer for — most often the decoded
output of an _approximate_ preview, which has no complete artifact to decode. For an 8-bit sRGB
source a display-referred histogram is the same thing as the samples; for a 16-bit, CMYK,
wide-gamut or HDR source it is not, and a clipped bar can mean the display rendering clipped
rather than the file. Those panels also show the transparent pixels excluded.

A luma histogram is offered for display-referred panels (Rec. 709 from the sRGB values). It is
not offered for source-referred panels, because luma cannot be derived from independent
per-channel counts; those panels say so and show the channels instead.

## Keyboard shortcuts

Nothing fires while the focus is in a text field, a number field or a select — typing always
wins. Arrow keys move the queue selection when the focus is inside the queue, and pan the image
otherwise. Every shortcut also has a visible control.

### Viewer

| Keys       | Action                                            |
| ---------- | ------------------------------------------------- |
| Space      | Toggle between the before and after images        |
| 1          | Zoom to fit                                       |
| 2          | Zoom to 100 % (one source pixel per device pixel) |
| 3          | Zoom to 200 %                                     |
| + / =      | Zoom in one step (up to 3200 %)                   |
| − / _      | Zoom out one step (down to 2 %)                   |
| 0          | Reset zoom and pan                                |
| Arrow keys | Pan (hold Shift for a larger step)                |
| [ / ]      | Move the split slider                             |
| , / .      | Previous / next frame or page                     |
| G          | Toggle the pixel grid                             |
| I          | Toggle the pixel inspector                        |

### Queue

| Keys              | Action                           |
| ----------------- | -------------------------------- |
| Up / Down         | Move the selection               |
| Shift + Up / Down | Extend the selection             |
| Ctrl + A          | Select every visible item        |
| Delete            | Remove the selected items        |
| Ctrl + O          | Add files with the native picker |

### Settings

| Keys                       | Action                                                 |
| -------------------------- | ------------------------------------------------------ |
| Ctrl + Z                   | Undo the last parameter or mask change                 |
| Ctrl + Y, Ctrl + Shift + Z | Redo                                                   |
| Ctrl + E                   | Request the exact export preview for the selected item |

### Application

| Keys   | Action                                                |
| ------ | ----------------------------------------------------- |
| F1, ?  | Open the shortcut reference                           |
| Escape | Close the open dialog, or cancel the mask being drawn |

## Appearance

The theme button in the header cycles **follow the operating system → light → dark**. The
animation button cycles **follow the operating system → on → off**; turning it off removes
every transition and animation in the application, not just some of them.

## “Demo data — no real encoding”

If you see that badge in the header (and `demo IPC` in the status bar), the application is
running without its backend — in a browser, or in a development session. Every image, size,
score and duration on screen is fabricated so that the interface can be exercised. Nothing is
being compressed, and none of the numbers mean anything.
