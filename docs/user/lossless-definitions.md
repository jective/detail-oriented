# What "lossless" means here

DetailOriented Pro never uses the word "lossless" loosely. There are five distinct
contracts; the one in force is shown in the settings panel and repeated in the export
report, and it is **verified**, not asserted.

> ⚠ **Quality 100 is not lossless.** A JPEG at quality 100 still quantises, still
> subsamples chroma unless you turn that off, and still round-trips through a DCT. No
> quality slider in any codec makes an encode lossless; only an explicitly lossless mode
> does, and only when the verification below passes.

---

## The five contracts

### 1 · Original file preservation

The output **is** the input, byte for byte. Established by comparing a BLAKE3 digest of
the whole file.

Incompatible with: a different destination format, cropping, resizing, denoising,
sharpening, applying the EXIF orientation to the pixels, any colour conversion, and any
metadata policy that removes fields. Requesting it alongside any of those is refused, with
the conflicting operations listed by name.

**Verification:** `ByteIdentity { digest }`.

### 2 · Reversible JPEG storage (JPEG → JPEG XL)

The original JPEG byte stream is reconstructible from the JPEG XL file. Requires

- a JPEG source,
- that JPEG to be _reconstruction-eligible_ — baseline or progressive Huffman, no
  arithmetic coding, no 12-bit; restart markers are fine,
- JPEG XL as the destination in **JPEG-reconstruction** mode.

No pixel operation may be requested: the point of this contract is that the original
bytes come back.

**Verification:** `JpegReconstruction { source_digest, reconstructed_digest, matched }` —
the reconstruction is actually performed and its digest compared.

### 3 · Decoded-sample losslessness

Every retained sample, channel, precision value, alpha value and interpretation survives
the round trip. The container may change; the numbers may not.

Refused when the settings include any of:

| Operation               | Why it breaks sample losslessness                               |
| ----------------------- | --------------------------------------------------------------- |
| resizing                | resampling computes new sample values                           |
| denoising               | filtering replaces sample values                                |
| sharpening              | the unsharp mask adds a scaled difference                       |
| palette reduction       | quantisation maps many colours onto few                         |
| precision reduction     | e.g. 16-bit samples into a destination that stores 8            |
| gamut conversion        | an ICC _conversion_ rewrites samples (an _assignment_ does not) |
| alpha flattening        | composites the image onto a background                          |
| lossy chroma conversion | 4:2:0/4:2:2/4:4:0 discards chroma samples                       |
| lossy encoding          | the encoder is not in a lossless mode                           |

The refusal names every conflicting operation and suggests an alternative; the contract is
never quietly downgraded.

#### Per-codec caveats this build enforces

- **WebP** — lossless VP8L discards the RGB under fully transparent pixels unless the
  `exact` option is on. Under this contract, `exact = false` is refused.
- **PNG** — the transparent-pixel policy must be _preserve_. The "allow alter" policy lets
  the optimiser rewrite hidden RGB for a smaller file; that is an appearance optimisation,
  not sample losslessness.
- **AVIF** — a lossless AV1 quantiser is not by itself an exact RGB round trip (it depends
  on the YUV matrix and bit depth). The mode is treated as a _request_; the result is
  verified end to end and reported on its merits.
- **JPEG lossless transforms** — rotation, flipping and cropping of coefficients are
  lossless _for the coefficients that remain_. A crop that is not MCU-aligned discards
  image content at the edge; the change summary labels it as a geometry loss even though
  no re-quantisation happened.

**Verification:** `SampleExact { decoder, samples_compared, mismatches, max_abs_diff }`.
The output is decoded again by a **different engine** from the one that encoded it and
compared sample by sample **at source precision** — never by converting both sides to
8-bit sRGB first. If any sample differs, the export fails rather than reporting success.

### 4 · Appearance-oriented optimisation

The picture looks the same; the representation may not. Hidden RGB under transparency,
colour type, bit packing, palette form and metadata may all change. This is a legitimate
and useful mode — it is simply **not** archival byte preservation and is never described
as such.

**Verification:** `Reopened { decoder }` — the artifact is reopened by an independent
decoder and its geometry and channel count checked.

### 5 · Visually similar lossy compression

Controlled by the codec's own parameters and compared with measurements. Perceptual scores
(SSIMULACRA2, Butteraugli) are guidance for a viewing condition, not a universal
guarantee.

**Verification:** `Reopened { decoder }`.

---

## When verification cannot be independent

If this installation has only one decoder for the destination format, asking that same
library whether it likes its own output proves very little. In that case the report says

> `NotVerified`: this build has no decoder for _format_ other than the encoding engine, so
> the check would not be independent.

That is deliberate. An honest "not verified" is more useful than a self-congratulatory
"verified".

---

## The four locks

Independent of the contract, four locks can be set. They are validated against everything
else and conflicts are reported before any work starts.

- **Samples** — rejects the whole table above.
- **Alpha** — rejects flattening, and rejects a destination that cannot store a full alpha
  channel.
- **Metadata** — requires the preserve-compatible policy.
- **Geometry** — rejects crop, resize, and applying the EXIF orientation.

---

## The export change summary

Every export produces a summary with an entry per affected category — geometry, chroma,
quantisation, denoise, sharpening, bit depth, gamut, alpha, metadata, frames/pages,
palette — each flagged `lossy` or not, plus the **effective contract** and a note for
every reason the requested contract could not be honoured.
