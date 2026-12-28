# HEIC / HEIF

HEIC is the format Apple devices use for photos. This page explains what DetailOriented Pro
can and cannot do with it, and — separately — what the patent situation is.

## Container vs coding: two different things

People say "HEIC" for two things that are not the same.

**HEIF** (High Efficiency Image File Format, ISO/IEC 23008-12) is a **container**. It is a
box-structured file — the same family as MP4 — that can hold one image, a burst, a sequence, an
alpha channel, a depth map, a thumbnail pyramid, EXIF, XMP and image transformations
(rotation, cropping) applied _by reference_ rather than by re-encoding pixels.

The **coding** is what is actually inside those boxes. HEIF does not care:

| Coding inside the container | Usual file extension | Brand                          |
| --------------------------- | -------------------- | ------------------------------ |
| **HEVC / H.265**            | `.heic`              | `heic`, `heix`, `hevc`, `heim` |
| **AV1**                     | `.avif`              | `avif`                         |
| JPEG                        | `.heic` (rare)       | `jpeg`                         |
| VVC / H.266                 | `.heic` (very rare)  | `vvic`                         |
| Uncompressed                | rare                 | `unif`                         |

So an `.avif` file _is_ a HEIF file — with AV1 inside. When this application says "HEIC" it
means **HEVC inside a HEIF container**, which is what a photo out of an iPhone contains. AVIF
has its own settings and its own page.

This distinction matters practically: a decoder that opens `.avif` will not necessarily open
`.heic`, because it needs a different video codec. That is exactly why this product ships two
separate stacks.

## What this build can do

HEIC is handled by a dedicated helper program (`heif-enc`, `heif-dec`, `heif-info`) that the
application runs as a separate process. It was built for this product because no ready-made
HEVC-capable HEIF library exists for Windows.

|             |                                                                                 |
| ----------- | ------------------------------------------------------------------------------- |
| Library     | libheif **1.23.4**                                                              |
| Encoder     | **x265 4.1** (build 215)                                                        |
| Decoder     | **libde265 1.1.2**                                                              |
| Bit depths  | 8-bit (Main), 10-bit (Main10), 12-bit (Main12)                                  |
| Chroma      | 4:2:0, 4:2:2, 4:4:4                                                             |
| Alpha       | yes — stored as a separate auxiliary image, as HEIF specifies                   |
| Lossless    | yes — 4:4:4, RGB (no colour transform); verified byte-identical on a round trip |
| JPEG in/out | libjpeg-turbo 3.2.0                                                             |
| PNG in/out  | libpng 1.6.58                                                                   |
| TIFF in     | libtiff 4.7.2                                                                   |

### The encoder settings you can set, and their real ranges

These come from the x265 plugin itself, not from a wishlist:

| Setting        | Default | Range / values                                                                                            |
| -------------- | ------- | --------------------------------------------------------------------------------------------------------- |
| Quality        | 50      | 0–100                                                                                                     |
| Lossless       | off     | on / off                                                                                                  |
| Preset         | `slow`  | `ultrafast`, `superfast`, `veryfast`, `faster`, `fast`, `medium`, `slow`, `slower`, `veryslow`, `placebo` |
| Tune           | `ssim`  | `psnr`, `ssim`, `grain`, `fastdecode`                                                                     |
| TU intra depth | 2       | 1–4                                                                                                       |
| Complexity     | —       | 0–100                                                                                                     |
| Chroma         | 4:2:0   | `420`, `422`, `444`                                                                                       |

Two things worth knowing:

- **Quality 100 is not lossless.** It is the top of a lossy quality scale. Lossless is a
  separate switch that changes the coding path (and forces 4:4:4 RGB). The application never
  equates the two.
- **Lossless HEIC files are large.** In our own round-trip test a 256×192 test image produced
  a 6.6 KB file at quality 50 and a 110 KB file in lossless mode. Lossless HEVC is not a good
  archival format; PNG, lossless WebP or lossless JPEG XL will usually be smaller.

### What this build deliberately cannot do

| Not supported                                  | Why                                                                                                                                                 |
| ---------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| Sharp-YUV chroma downsampling                  | would require a separate libwebp build inside the helper; standard downsampling is used instead                                                     |
| AVIF through this helper                       | AVIF is produced by a separate, dedicated AV1 stack so there is exactly one AV1 implementation in the product                                       |
| VVC, AVC, JPEG 2000, uncompressed HEIF codings | not compiled in                                                                                                                                     |
| Loading codec plugins from your machine        | dynamic plugin loading is disabled, so the helper's behaviour is exactly what was built and tested — it cannot silently pick up a different encoder |
| Depth maps, burst/sequence editing, gain maps  | not implemented                                                                                                                                     |

### Reading Apple HEIC files

Photos from an iPhone are HEVC-in-HEIF and decode with libde265. Some Apple files also carry a
depth map, a gain map or a burst sequence; this build reads the primary image and does not
silently discard the others without saying so — anything dropped is reported.

## Patents — read this separately from licensing

**This is not a copyright-licence question, and the two must not be confused.**

HEVC (H.265) is covered by a large number of patents, administered through several licensing
pools (Access Advance, MPEG LA/Via LA, Velos Media) and by holders outside any pool. HEIC files
you _create_ use HEVC coding.

Concretely:

- x265 is free software under the GNU GPL. **The GPL grants copyright permissions. It does not
  grant patent licences to the HEVC standard**, and neither does DetailOriented Pro's own
  licence.
- Accepting or complying with the GPL therefore does **not** make HEIC encoding royalty-free
  anywhere in the world.
- Whether a royalty is owed for encoding, decoding or distributing HEVC content depends on your
  jurisdiction, your use, and the applicable patents. In many jurisdictions personal use of a
  decoder is not pursued, while commercial products that encode are. That is a factual
  observation, not legal advice.
- **If you are shipping a product, distributing HEIC files commercially, or operating at scale,
  take your own legal advice.** Nobody involved in this project can give it to you.

The same caveat applies, in a milder form, to any codec: AV1 (AVIF) and WebP ship with explicit
patent grants from their sponsors, which is a materially better position than HEVC's, but no
grant is a guarantee against a third party's claim.

### If you would rather avoid the question

Practical alternatives with comparable or better compression and explicit patent grants:

- **AVIF** — AV1 coding, Alliance for Open Media Patent License. Widely supported in browsers.
- **JPEG XL** — royalty-free by design; excellent for photographic and lossless work, though
  browser support is still uneven.
- **WebP** — BSD-licensed with an additional IP rights grant; universally supported.

All three are available in this application, and it can convert HEIC input into any of them.

## Troubleshooting

**"HEIC export is unavailable."** The helper executables are missing from the installation's
`native/` folder. Reinstall; if the problem persists, the build you have was made without the
HEIC helpers.

**A HEIC file will not open.** Check whether it is actually HEVC. Run the bundled
`native/heif-info.exe <file>` — it prints the MIME type, brand, coding, bit depth and chroma. A
file whose brand is `avif` should be opened as AVIF.

**A HEIC file opens elsewhere but not here, or vice versa.** Most non-Apple software uses the
same libheif this product does; a file that fails in both is usually genuinely non-conformant.
Windows Photos needs Microsoft's separately-installed HEIF Image Extensions to show `.heic`
thumbnails, which is a Windows issue, not one this application can fix.

---

Licence details for every component named here are in
[`docs/user/licensing.md`](licensing.md) and, in full, in `THIRD-PARTY-NOTICES.md` inside the
installation directory.
