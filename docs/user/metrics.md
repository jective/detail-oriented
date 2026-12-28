# Quality metrics, difference maps and Optimize to Target

DetailOriented Pro can tell you _how different_ an output is from what it came from, and it
can search for the smallest file that still meets a quality bar. This page says exactly what
those numbers mean, how they were produced, and what they cannot tell you.

The short version: every score on screen is a measurement of two specific images under one
stated convention. Nothing is estimated, interpolated or scaled to look better.

---

## 1. What is being compared

A score always compares **two images the app actually has**, at the same size:

| Buffer                  | What it is                                                                           |
| ----------------------- | ------------------------------------------------------------------------------------ |
| the output              | the encoded file, decoded again — what a viewer will see                             |
| the processed reference | your image after resizing, sharpening and colour conversion, but **before** encoding |
| the original            | your source image, mapped to the output's geometry                                   |

You choose which pair with the **comparison basis**:

- **Compression only** — output vs the processed reference. This isolates what the encoder
  did. Resizing and sharpening have already been applied to both sides, so they do not
  count against the score.
- **Total processing change** — output vs the original. This is the whole difference between
  what you started with and what you will get, including the resize, the sharpening and the
  colour conversion.

The same file scores very differently under the two, so the basis is written into every
score's _convention_ line. If a number is quoted anywhere without its basis, it is
incomplete.

### Exact previews only

A canonical score needs an **exact** preview: the full image encoded with your real export
settings, metadata muxed in, then decoded back. An _approximate_ preview encodes a reduced
or cropped image to stay responsive, so its pixels describe a file you are never going to
receive. The app measures exact previews; Optimize to Target forces exact previews for every
candidate it tries.

---

## 2. The metrics

| Metric          | Direction           | Range    | Where it comes from                                 |
| --------------- | ------------------- | -------- | --------------------------------------------------- |
| **SSIMULACRA2** | higher is better    | −∞ … 100 | the pinned libjxl `ssimulacra2` reference tool      |
| **Butteraugli** | **lower** is better | 0 … ∞    | the pinned libjxl `butteraugli_main` reference tool |
| **PSNR**        | higher is better    | 0 … ∞ dB | built into this app                                 |

SSIMULACRA2 and Butteraugli are **not reimplemented** here. The app runs the libjxl project's
own reference executables, shipped in the application bundle, on two PNG files it writes for
the purpose. That means any score can be reproduced outside the app, and it means the numbers
are comparable with everyone else's who uses the same tools.

The version is _probed_, never hard-coded. The app asks the sibling `cjxl --version` for the
build it came from and records the answer — including where the answer came from — in the
score's `engine_version`. If no witness can be found it says `unknown` rather than printing
a version it is not sure of.

### Butteraugli's second number

Butteraugli reports two figures: the **maximum** distance anywhere in the image (the primary
value) and the **3-norm** of its distance map (shown as the secondary value). The maximum
tells you about the single worst region; the 3-norm is less dominated by one bad pixel and is
usually the better summary of overall damage.

### PSNR, precisely

`PSNR = 10 · log₁₀(peak² / MSE)`

- `peak` is the full-scale sample value of the buffers being compared: 255 at 8 bits, 65535
  at 16 bits.
- `MSE` is the mean squared error over the samples in the analysed area.
- The headline figure **pools** R, G and B into one mean squared error. This is the
  conventional definition. It is _not_ the average of the three per-channel dB values, which
  is a different and larger number — both are shown, so they can be told apart.
- Luma is Rec. 709 `Y' = 0.2126 R' + 0.7152 G' + 0.0722 B'` computed on the **non-linear**
  sRGB samples. That is what "PSNR-Y" means in codec literature. It is not a photometric
  luminance.

Identical inputs give MSE = 0, for which PSNR is infinite. There is no infinity in the data
format the app uses to report scores, so a finite stand-in (999 dB) is reported **and the
score carries a note saying the inputs were sample-identical**. Read the note, not the 999.

---

## 3. The conventions every score is produced under

These are stated in each score's _convention_ line so you never have to guess:

- **Colour.** Both sides are the display-referred sRGB result of the app's single colour
  pipeline. They are written as PNG with an `sRGB` chunk (rendering intent: perceptual), so
  `butteraugli_main` converts from a stated colour space rather than assuming one.
- **Precision.** The PNG pair is written at the bit depth the display pipeline produced — 8
  or 16 — never upscaled and never truncated. PSNR's peak follows that depth.
- **Transparency.** Composited first; see below.
- **Butteraugli viewing conditions.** Intensity target **80 nits**, passed explicitly. That
  is the tool's own documented default for SDR input; it is spelled out on the command line
  so the convention is recorded rather than inherited.
- **Geometry.** Identical on both sides, checked before either file is written. Buffers of
  different sizes are refused, not resampled — resampling one side to match would change the
  score by an unknown amount.

---

## 4. Transparency

Both reference tools measure opaque images. So when either side has transparency, the app
**composites both sides onto a background colour you choose** (black, white, or a custom
colour) before measuring, and says so in the notes and the convention line.

This matters: **the background changes the score.** Measured on this project's own test
corpus, `rgba_alpha_gradient_256.png` with a quality-50 JPEG distortion scores about
**82.9 on black** and **84.1 on white** — the same two images, two different numbers. If you
compare scores, compare them on the same background.

The alpha channel itself is not thrown away. The **alpha difference view** is computed from
the two alpha planes _before_ compositing, so a format that silently flattened your
transparency shows up there even though the composited score cannot see it.

When neither image has transparency the notes say so explicitly, so a stated background is
never mistaken for something that affected the result.

---

## 5. High dynamic range

SSIMULACRA2 and Butteraugli are **SDR** metrics. Feeding them HDR-referred samples — PQ or
HLG encoded values — produces a number with no defined meaning.

So:

- If your source is HDR and you have chosen an explicit tone-mapping policy, the app measures
  **the SDR rendering** — the image you actually see — and every result says which policy
  produced it. The score describes that rendering, not the HDR original.
- If your source is HDR and no SDR mapping has been chosen, **metrics are refused** with an
  explanation. The app will not print a number it knows to be meaningless.

---

## 6. What area was measured

Every score carries its **extent**, and the result carries a plain-language **scope** line,
so a crop score can never be mistaken for a whole-image score.

| Extent         | Meaning                                                        |
| -------------- | -------------------------------------------------------------- |
| **Full image** | the whole output, at the common geometry. The canonical score. |
| **Crop**       | one rectangle you selected. Scored over that rectangle only.   |
| **Region**     | the **bounding box** of a protection region.                   |
| **Sampled**    | a survey over a grid of tiles, not the whole image.            |

Two of these need care:

**Region** scores use the region's bounding box. If the region is feathered or
non-rectangular, that shape is **ignored for scoring** — the reference tools take a
rectangular image, and filling the outside of a mask with a flat colour would move the score
by an unknown amount. The result says this every time.

**Sampled** scores are a survey and are labelled as one:

- SSIMULACRA2 is reported as the **arithmetic mean of the tile scores**, with a note saying
  so. SSIMULACRA2 is not additive; this is not the score the tool would give the whole image.
- Butteraugli is reported as the **largest maximum distance over the tiles** — a true maximum
  over the sampled area. The 3-norm is **not** reported, because norms over disjoint tiles do
  not combine, and inventing one would be a fabrication.
- PSNR **is** exact: it is a mean of squared errors, and the errors of disjoint tiles pool
  correctly. This is the one aggregation on this page that needs no apology.
- **No difference map is produced** for a sampled measurement. A single image assembled from
  disjoint tiles would misrepresent where the differences are.

---

## 7. Difference maps

Difference maps are **diagnostics, not scores**. Each is a separate view with its own legend,
its own units and an honest label. None of them is "an SSIMULACRA2 map": SSIMULACRA2 produces
a single number and no map at all.

| View                | What it shows                                                   |
| ------------------- | --------------------------------------------------------------- |
| **Butteraugli**     | Butteraugli's own per-pixel perceptual distance                 |
| **Absolute RGB**    | the largest per-channel difference, over R, G and B             |
| **Absolute luma**   | the difference in Rec. 709 luma of the non-linear samples       |
| **Absolute chroma** | the magnitude of the Cb/Cr difference                           |
| **Alpha**           | the difference between the two alpha planes, before compositing |

**The Butteraugli map is the real thing.** It is the false-colour image
`butteraugli_main --distmap` writes, passed through unmodified and unamplified. Its legend
range is the actual minimum and maximum of the raw distances the tool reports through
`--rawdistmap`. This is the only per-pixel perceptual map in the application.

**The four absolute-difference views are computed by this app** and are plain arithmetic.
Values are normalised to _fraction of full scale_ (0–1) so that an 8-bit and a 16-bit
comparison read the same way, then drawn as a grayscale ramp: black is no difference, white
is the top of the legend range.

### Amplification

Real compression differences are often too small to see raw. You can **amplify** an
absolute-difference view: the displayed value is `raw × amplification`, clamped.

Amplification never hides. It is reported in three places — the map's `amplification` field,
the legend's maximum (at 20× the legend tops out at 0.05 of full scale rather than 1.0), and
the colouring description, which states the multiplier and the largest difference actually
present. An amplified view can therefore never be read as a measurement. The default is 1.0,
i.e. raw; an amplified map is always a deliberate choice.

A nonsensical amplification (zero, negative, not a number) falls back to raw, and the notes
say it was ignored.

---

## 8. What a score does _not_ tell you

**A threshold is not a guarantee of invisibility.** The `ssimulacra2` tool's own usage text
offers guidance — roughly 90 for "visually lossless in a flicker test at 1:1", 80 for
"impossible to distinguish in a side-by-side at 1:1" — and those bands are useful. They are
also **averages over test corpora, at 1:1, under particular viewing conditions**. They are
not promises about your image, your screen, your zoom level or your eyes.

Content matters enormously. Measured on this project's own corpus, with the compression-only
basis and the app's default JPEG engine:

| Fixture                        | Encode   | Bytes   | SSIMULACRA2 | Butteraugli max / 3-norm |
| ------------------------------ | -------- | ------- | ----------- | ------------------------ |
| `photo_synthetic_1024x768.png` | JPEG q30 | 39 417  | 29.94       | 4.686 / 2.292            |
| `photo_synthetic_1024x768.png` | JPEG q95 | 361 775 | 85.16       | 1.205 / 0.538            |
| `noise_rgb_512.png`            | JPEG q30 | 74 181  | **−17.65**  | 11.010 / 7.875           |
| `noise_rgb_512.png`            | JPEG q95 | 308 274 | **30.95**   | 8.939 / 7.293            |

(The two JPEG rows per fixture were produced by an independent JPEG codec for measurement
purposes; the point is the spread, not those exact encoders.)

Look at the noise rows. A quality-95 JPEG of random noise scores **30.95** — a number that
on a photograph would mean "low quality" — because fine random detail is exactly what a DCT
codec cannot keep. Nothing is wrong with the encoder or the metric; the content is simply
incompressible. A single global threshold applied across a mixed batch will reject files that
are fine and accept files that are not.

Two more limits worth stating:

- **Quality 100 is not lossless.** In the end-to-end measurements below, JPEG quality 100 of
  the synthetic photograph scores **88.45**, not 100. Lossless is a separate, numerically
  verified contract — see `docs/user/lossless-definitions.md`.
- **Metrics do not see metadata, colour tags, page count or timing.** An output can score 100
  and still have lost your ICC profile or your animation delays. The change summary and the
  verification report cover those; a score does not.

---

## 9. Optimize to Target

Optimize to Target answers one of two questions:

- "What is the **best quality** I can get inside this file size?"
- "What is the **smallest file** that still measures at least this well?"

or both at once. It works by encoding **complete** artifacts at different settings and
measuring them. Nothing is extrapolated from a crop or a reduced-size encode: an estimate is
refused rather than used as a measurement.

### What it varies

One parameter — the format's primary quality control:

| Format  | Parameter searched                                                                        |
| ------- | ----------------------------------------------------------------------------------------- |
| JPEG    | quality 1–100, or Jpegli distance 25–0.01                                                 |
| WebP    | quality 0–100                                                                             |
| AVIF    | quality 0–100 (alpha quality follows colour)                                              |
| JPEG XL | distance 25–0.01                                                                          |
| HEIF    | quality 0–100                                                                             |
| TIFF    | quality 1–100, for JPEG or WebP compression only                                          |
| PNG     | palette size 2–256 colours — **only if you have explicitly enabled palette quantisation** |

Everything else in your export settings is left exactly as you set it.

**Lossless destinations have nothing to search.** Plain PNG, APNG, QOI, BMP, lossless
WebP/AVIF/JPEG XL/HEIF and lossless JPEG transforms are reported as _infeasible_ with the
reason, and the app suggests what would work instead. It will never quietly switch you to a
lossy setting you did not ask for. PNG is the one interesting case: once you have turned on
palette quantisation, the palette size _is_ a real quality control and the search will use
it.

### The algorithm

Positions along the parameter are normalised so `0` is the smallest/worst encode the format
offers and `1` the largest/best. Distance-based parameters run backwards and are flipped in
exactly one place, so the rest of the search never needs a special case.

1. **Bracket.** Probe both ends, then a coarse grid (0, 1, ½, ¼, ¾). Probing the ends first
   is worth it on its own: if the format's best already fits your budget there is nothing to
   trade off, and if its worst still does not fit, your target is impossible and the app says
   so immediately.
2. **Narrow.** Two different refinements, depending on what has been found:
   - Something already meets every constraint → bisect between it and the lowest failing
     position above it, pushing quality as high as the constraints allow.
   - Nothing meets every constraint _yet_, and the two constraints pull against each other
     (one position is small enough but scores too low; a higher one scores well enough but is
     too big) → bisect **between** them. A feasible band can fall entirely between two grid
     points, and without this step a perfectly good answer would be reported as impossible.
3. **Verify.** Probe the next couple of _adjacent settings_ above the winner — the next
   integer quality, not the next fraction. If they fail, the answer is confirmed at the
   boundary. If one succeeds, this encoder is not monotone here; the better candidate is
   adopted and the result says so.

Settings are never encoded twice: quality parameters quantise, so bisection converges onto
settings already measured, and those repeats cost nothing.

### Monotonicity is not assumed

Bigger quality _usually_ means a bigger file and a better score — but not always. Encoders
change internal decisions at thresholds, rate control can produce a slightly larger file at
slightly lower quality, and measured scores carry noise. A plain bisection returns a wrong
answer in those cases without noticing.

That is what step 3 is for, and it is honest about its reach: it checks the **immediate
neighbours**. A feasible island several settings above the winner is beyond what a bracketing
search can see, and the notes never claim otherwise. The result is always described as _the
best candidate actually measured_ — never as a proven optimum.

### What you get back

- The best **verified feasible** candidate, with its settings, its exact byte count, its
  measured scores, and a cache key export can reuse without re-encoding.
- **Every** candidate that was measured, feasible or not, ordered from lowest to highest
  quality setting — so you can see the real size/quality curve rather than one claim.
- Notes explaining what the search did, which budget stopped it, whether the winner was
  verified, and whether any non-monotonicity was found.
- If nothing met the constraints: `infeasible`, plus all the candidates, so the constraint
  that could not be met is visible.

### Budgets and cancellation

You set a maximum number of candidates and a maximum wall-clock time; whichever runs out
first stops the search, and the notes say which. A couple of candidates are held back from
the narrowing phase so verification always gets to run — confirming the answer is worth more
than one more halving of an interval that is already close. Cancelling stops the search
immediately and kills any measurement tool that is running.

A quality floor is measured only when you set one. With a size-only target no measurement is
performed at all, which saves two process launches per candidate.

**A quality floor with no measurement is never treated as met.** If a candidate could not be
measured, it does not count as satisfying the floor.

### Measured end to end on this corpus

`photo_synthetic_1024x768.png`, the app's default JPEG engine, compression-only basis, real
complete encodes measured by the real `ssimulacra2`:

| JPEG quality | Bytes   | SSIMULACRA2 |
| ------------ | ------- | ----------- |
| 1            | 2 864   | −71.13      |
| 26           | 12 805  | 14.81       |
| 51           | 29 662  | 39.91       |
| 75           | 72 875  | 59.33       |
| 88           | 150 012 | 70.73       |
| 91           | 186 503 | 74.30       |
| 100          | 534 499 | 88.45       |

- A **60 000-byte budget** resolved to quality **70** at **59 354 bytes** — the search also
  measured quality 71 at 62 815 bytes and 72 at 65 566 bytes, so the answer sits on the real
  boundary rather than near it.
- A **SSIMULACRA2 ≥ 70 floor under a 200 000-byte budget** resolved to quality **91** at
  **186 503 bytes**, scoring **74.30**. The coarse grid found nothing feasible here — quality
  75 scored 59.33 and quality 100 was 534 499 bytes — and the two-sided narrowing step is
  what found the band in between.
- The smallest JPEG this pipeline will produce for that image is **2 864 bytes**, so any
  budget below that is genuinely impossible and is reported as such.

Your images will give different numbers. These are recorded so the behaviour above can be
checked, not as expectations for your own files.

---

## 10. Reproducing a score by hand

Every score is reproducible, and this is the intended way to check the app is not flattering
itself. While a measurement runs, the app writes the two PNG files it hands to the tools into
its scratch directory under `metrics/<request-id>/work/` as `reference-0.png` and
`distorted-0.png`. Given those, the app's numbers are exactly:

```
ssimulacra2 reference-0.png distorted-0.png
butteraugli_main reference-0.png distorted-0.png --intensity_target 80 --pnorm 3
```

Same executables, same arguments, same files, same output.

---

## 11. Known gaps in this build

- **No linear-light metric.** All measurements are made on display-referred sRGB samples,
  which is the right domain for SSIMULACRA2 and Butteraugli (both convert internally from the
  stated sRGB) and the conventional domain for PSNR-Y. A linear-light PSNR variant would need
  source-referred sample buffers from the preview, and the pipeline does not produce them in
  this build. Rather than measure a linear metric on display data and call it linear, the
  option is absent.
- **Sampled tiles are a fixed grid.** Tiles are 256×256 on an even grid, capped at 16.
  There is no content-aware tile selection.
- **Region scoring is bounding-box only**, as described in §6.
- **Target search follows one parameter.** It does not trade off, say, chroma subsampling or
  resize against quality; those stay exactly as you set them.
