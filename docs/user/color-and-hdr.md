# Colour management, HDR and the display path

## Assignment versus conversion

These are different operations and DetailOriented keeps them apart.

- **Assignment** changes how the numbers are _interpreted_. No sample changes. Only valid
  on untagged data: assigning a profile over an existing one silently reinterprets the
  image, so it is refused with a suggestion to convert or strip instead.
- **Conversion** changes the _numbers_ so the appearance is preserved in a new space. Runs
  through LittleCMS with an explicit rendering intent and black-point-compensation flag.

## The five ICC actions

| Action       | Samples                | Output tag                                                                              |
| ------------ | ---------------------- | --------------------------------------------------------------------------------------- |
| **Preserve** | unchanged              | whatever was embedded (or nothing)                                                      |
| **Assign**   | unchanged              | the chosen profile — untagged input only                                                |
| **Convert**  | rewritten by LittleCMS | the destination profile, if _embed_ is on                                               |
| **Strip**    | unchanged              | none; the output becomes untagged                                                       |
| **Embed**    | unchanged              | makes an _implied_ profile explicit (e.g. sRGB from CICP or JFIF) — untagged input only |

If **Convert** is used with _embed_ off, the report warns: the converted samples will be
read by everything downstream as untagged data, which is almost never what you want.

## Rendering intents

All four ICC intents are available and map 1:1 onto LittleCMS:

| Intent                      | LittleCMS                                        |
| --------------------------- | ------------------------------------------------ |
| Perceptual                  | `INTENT_PERCEPTUAL` (0)                          |
| Media-relative colorimetric | `INTENT_RELATIVE_COLORIMETRIC` (1) — the default |
| Saturation                  | `INTENT_SATURATION` (2)                          |
| ICC-absolute colorimetric   | `INTENT_ABSOLUTE_COLORIMETRIC` (3)               |

**Black point compensation** is a separate switch and is applied by the transform itself,
not simulated afterwards.

## Bundled profiles

Only profiles with redistribution rights we can verify are shipped, and they are
**generated at runtime by LittleCMS** from published primaries and tone curves rather than
copied from a vendor file:

sRGB · linear sRGB · Display P3 · an Adobe-compatible RGB (1998) primaries/γ2.2 profile
(named "ClayRGB", following the elles convention — it is not an Adobe file) · a
ProPhoto/ROMM-primaries γ1.8 profile ("LargeRGB") · Rec.2020 · Gray γ2.2 · Gray sRGB TRC ·
Lab D50.

**Adobe profiles are never bundled.** You can load your own ICC files, including CMYK
ones, and they are used exactly as supplied.

## Untagged data

**RGB** — three policies:

- _Assume sRGB_ (default; the web's convention),
- _Assume selected_ — a profile you choose,
- _Refuse conversion_ — preserve and strip still work; a conversion is refused with an
  explanation. Previews still have to show something, so they interpret the samples as
  sRGB **for display only** and say so.

**CMYK** — no CMYK profile with verifiable redistribution rights is bundled, so untagged
CMYK cannot be interpreted without help:

- _Require a user profile_ (default) — conversions are refused until you load one. The
  preview falls back to a naive inversion, labelled as an approximation.
- _Use selected_ — your chosen default CMYK profile.

## Conflicting signalling

When an ICC profile and non-ICC signalling (CICP, JFIF, EXIF colour space) disagree:
_prefer ICC_ (default, matching most viewers), _prefer CICP_, or _fail and ask_. The
conflict is always reported, whichever way it is resolved.

## Malformed profiles

An embedded profile LittleCMS cannot open is either **treated as untagged** (default; the
untagged policy then applies and the report says so) or **fails the item**. It is never
silently ignored and its description is never guessed.

## Soft proofing

Soft proofing is a **preview aid**, not a conversion. Choosing a proof profile does not
turn your export into CMYK; CMYK export is a separate, explicitly validated destination.

The proof transform supports paper-white simulation (absolute colorimetric to the display),
black-ink simulation, and an out-of-gamut warning overlay in a colour you choose. What you
see still depends on your display's calibration and the OS/webview colour path — a
soft proof on an uncalibrated screen is an indication, not a contract proof.

## Precision

Transformations run at high internal precision. A 16-bit or float source is **not**
quantised to 8 bits before being colour-managed: the conversion and the precision change
happen in one LittleCMS call, so the rounding happens once, at the end.

## HDR

Two policies, and only two:

- **Preserve or fail** (default) — HDR signalling and samples are carried through when the
  destination supports them (AVIF, JPEG XL, HEIF, PNG, TIFF, OpenEXR). When it does not,
  the item **fails** with a suggestion. It is never quietly flattened to SDR.
- **Tone map** — an explicit, documented operator:
  - _Reinhard (luminance)_ — extended Reinhard applied to luminance in linear light,
  - _Clip_ — linearise and clip to the SDR range, described as clipping because that is
    what it is.

  Both take a target peak in nits. The report states the operator, the target, the
  source's measured peak and the fraction of pixels above SDR white.

**Tone mapping never happens implicitly.** Previews of HDR sources are an exception in
one direction only: to show an HDR image on an SDR display the preview _must_ map it, and
when it does the result is flagged `sdr_rendering_of_hdr` and labelled in the UI. No
claim of reference HDR mastering accuracy is made for an ordinary webview.

## The display path

There is exactly **one** way pixels reach the interface: `do_color::to_display_srgb8`,
which produces sRGB-tagged 8-bit buffers. The OS and the webview then apply the monitor
transform — once. The app does not apply a monitor profile itself, because doing so on top
of the system's own transform is the classic double-correction bug.

Consequences worth knowing:

- Every preview buffer — output, processed reference, and original — goes through the same
  function, so a difference you see between them is a real difference in the image, not an
  artefact of two different conversion paths.
- Actual appearance depends on your display's calibration and profile, and on the
  OS/webview colour path. Two machines showing the same file can legitimately differ.
- Wide-gamut display support is feature-detected; where it is unavailable the preview is
  an sRGB rendering and says so.

## Linear-light resampling

Resampling in linear light avoids the darkening that gamma-encoded averaging produces on
high-contrast edges. It is an **explicit, colour-managed** operation: the image is
converted to a linear-TRC profile with the _source's own primaries_, resampled, and
converted back.

Generating that linear twin currently requires the source to resolve to one of the bundled
profiles — which covers untagged images, CICP-signalled images, and anything already
converted to a bundled profile. An image with an arbitrary embedded ICC profile is
**refused** with an explanation rather than resampled in a space that would clip its
gamut. See ADR 0005.

## Histograms

Histograms are labelled with the space they were computed in:

- **source-referred** — the samples as stored, at their own precision, in their own colour
  space. Clipping counts here are a property of the file.
- **display-referred** — after the display pipeline, i.e. what you are looking at.

The two are never mixed, and the label travels with the data.
