# Metadata policies

Five policies, with exact field lists. Every export produces a **dropped-field report**
naming each block, field, what happened to it and why, and can optionally write a JSON
**sidecar** containing the source metadata in full.

> **ICC profiles are not privacy metadata.** The embedded colour profile is controlled
> entirely by the colour settings (see `color-and-hdr.md`) and is never removed by a
> metadata policy. A profile is dropped only when the destination container cannot carry
> one, and that is reported.

---

## Field groups

Every EXIF tag, XMP property and IPTC dataset this build recognises is classified into
exactly one group, or as **structural**.

| Group               | Contents                                                                                                           |
| ------------------- | ------------------------------------------------------------------------------------------------------------------ |
| `exif_technical`    | Exposure time, F-number, ISO, focal length, flash, metering, white balance, and the rest of the capture parameters |
| `timestamps`        | DateTime, DateTimeOriginal, DateTimeDigitized, sub-second and offset tags, XMP `xmp:CreateDate`/`ModifyDate`       |
| `camera_make_model` | Make, Model (not serial numbers)                                                                                   |
| `lens_info`         | Lens make, model, specification, `aux:Lens*`                                                                       |
| `serials_and_ids`   | Body and lens serial numbers, `ImageUniqueID`, `CameraOwnerName`                                                   |
| `gps`               | The whole GPS IFD and XMP location properties                                                                      |
| `maker_note`        | `MakerNote` — opaque, vendor-specific, frequently containing offsets into the original image                       |
| `thumbnail`         | The embedded EXIF thumbnail in IFD1                                                                                |
| `attribution`       | Artist, Copyright, `dc:rights`, `dc:creator`, `xmpRights:*`, `photoshop:Credit`, IPTC By-line and Copyright Notice |
| `descriptive`       | Title, description, keywords, rating, `dc:title`, `dc:description`, `dc:subject`                                   |
| `edit_history`      | `xmpMM:History`, document and instance IDs                                                                         |
| `native_text`       | Format-native text: PNG `tEXt`/`iTXt`/`zTXt`, TIFF `ImageDescription`, JPEG `COM`                                  |
| `software`          | EXIF `Software`, XMP `xmp:CreatorTool`                                                                             |

**Structural** fields describe the stored pixels — dimensions, orientation, resolution,
bits per sample, photometric interpretation, colour-space tags, sub-IFD pointers. They are
never treated as privacy data, and the dimension/orientation/resolution ones are
**regenerated from the finished image** rather than copied.

---

## The policies

### Preserve compatible (default)

Keeps every group the destination can carry, with two exceptions that apply **only when
the geometry changed** (a crop, resize or orientation change):

- the embedded **thumbnail** is dropped — an old thumbnail of a differently-shaped image
  is worse than none, and this build does not render a replacement;
- the **MakerNote** is dropped — it is opaque and cannot be validated against the new
  geometry.

Both drops are reported with that reason. Tags this build does not recognise are kept.

### Privacy-safe

Removes, always:

- `gps`
- `serials_and_ids`
- `maker_note`
- `thumbnail`
- `edit_history`

Keeps: `exif_technical`, `camera_make_model`, `lens_info`, `attribution`, `descriptive`,
`native_text`, `software`, and `timestamps` — **unless** you tick _also drop capture
timestamps_, which removes `timestamps` too.

Unrecognised tags are **dropped**. Every restrictive policy is a whitelist: a tag this
build cannot classify cannot be shown to be free of identifying data.

### Attribution only

Keeps `attribution` and nothing else. Intended for publishing where the credit line must
survive and nothing else should.

### Custom

You pick the groups. The same whitelist rule applies to unrecognised tags.

### Strip optional

Removes every group. Structural fields still describe the output correctly, and the ICC
profile is still governed by the colour settings.

---

## What is rewritten, never copied

After any transformation the following are regenerated from the actual output:

- EXIF `ImageWidth` (0x0100) and `ImageLength` (0x0101)
- EXIF `PixelXDimension` (0xA002) and `PixelYDimension` (0xA003)
- EXIF `Orientation` (0x0112) — set to **1** once the pixels have been rotated, or left at
  the stored value when you chose to preserve the tag instead
- EXIF `XResolution`, `YResolution`, `ResolutionUnit` (0x011A/0x011B/0x0128) — from the
  density you asked for; removed when there is none
- XMP `tiff:ImageWidth`, `tiff:ImageLength`, `tiff:Orientation`, `exif:PixelXDimension`,
  `exif:PixelYDimension` — **only if the packet already contained them.** A property that
  was not there is not invented.

---

## What each destination can carry

| Destination           | EXIF             | XMP         | IPTC           | ICC                     | Native text | CICP            |
| --------------------- | ---------------- | ----------- | -------------- | ----------------------- | ----------- | --------------- |
| JPEG                  | ✓ (APP1)         | ✓ (APP1)    | ✓ (APP13/8BIM) | ✓ (APP2, multi-segment) | ✓ (COM)     | —               |
| PNG / APNG            | ✓ (`eXIf`)       | ✓ (`iTXt`)  | —              | ✓ (`iCCP`)              | ✓           | ✓ (`cICP`)      |
| WebP                  | ✓                | ✓           | —              | ✓                       | —           | —               |
| AVIF / HEIF           | ✓                | ✓           | —              | ✓ (`colr`)              | —           | ✓ (`colr` nclx) |
| JPEG XL               | ✓                | ✓           | —              | ✓                       | —           | ✓               |
| TIFF                  | ✓ (it _is_ TIFF) | ✓ (tag 700) | ✓ (tag 33723)  | ✓ (tag 34675)           | ✓           | —               |
| GIF                   | —                | —           | —              | —                       | ✓ (comment) | —               |
| BMP / ICO / QOI / PNM | —                | —           | —              | —                       | —           | —               |

PNG has no standard IPTC-IIM chunk and WebP has no IPTC chunk, so those blocks are dropped
with the reason "_format_ cannot carry IPTC-IIM" rather than lost silently.

---

## The sidecar

Ticking _write a metadata sidecar_ produces `<name>.metadata.json` next to the artifact
containing the metadata **as found in the source, before policy filtering**:

- EXIF — every parsed field with its IFD, tag number, name and value, the raw block in
  base64, and the embedded thumbnail if there was one;
- XMP — the packet verbatim plus the list of namespaced properties found;
- IPTC — every dataset with its record/dataset numbers, label and text, plus the raw block;
- ICC — length and base64 (this file does not parse profiles and will not guess a name);
- native text records;
- the full export report.

Blocks that could not be parsed appear with their raw bytes and a `parse_error` string.
Nothing is silently omitted.

So a privacy-safe export can still leave you a complete record of what was removed —
which is precisely why the sidecar should not be shipped alongside a file you sanitised
for publication.
