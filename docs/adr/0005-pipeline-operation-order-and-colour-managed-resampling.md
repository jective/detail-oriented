# ADR 0005 — Pipeline operation order, colour-managed resampling and codec indirection

Status: accepted (workstream B, 2026-09-08)
Supersedes: nothing. Related: ADR 0001 (process model), ADR 0003 (IPC schema).

## Context

`do-pipeline` orchestrates every destructive operation the app performs. Three decisions
had consequences beyond the crate and are recorded here.

## 1 · Fixed operation order

```text
decode → orientation → crop → denoise → resize → sharpen → colour → metadata → encode → verify
```

**Decision.** The order is fixed, shown in the UI and enforced in
`do_pipeline::process_frame`.

**Why this order.**

- _Denoise before resize._ Denoising after a downscale filters structure that resampling
  has already created out of the noise, which both removes real detail and leaves the
  noise's low-frequency component behind. Denoising first also lets the resampler average
  cleaner samples.
- _Sharpen after resize._ An unsharp radius means something at output scale; sharpening
  before a downscale produces halos that the resampler then aliases.
- _Colour after geometry._ Conversions are per-sample and commute with geometry in exact
  arithmetic, but doing them last means only one transform runs on the (usually smaller)
  output, and it keeps the "assignment vs conversion" decision next to the encoder that
  will embed the profile.
- _Metadata after everything._ The structural EXIF fields can only be rewritten once the
  final pixel dimensions and orientation are known.

**Consequence.** Protection masks are built in oriented, pre-crop coordinates (matching
`MaskRegion`'s documentation), cropped with the image, and _rescaled_ before the sharpen
stage. A mask therefore tracks the same pixels through the whole pipeline.

## 2 · Linear-light resampling only from a colorimetry we can linearise

**Decision.** `ColorSettings::linear_light_resampling` converts the image to a
**linear-TRC profile with the source's own primaries**, resamples, and converts back. That
requires generating a linear twin of the source profile, which
`do_color::linear_variant_of` can do only for the bundled built-ins. When the resolved
source profile is not one of them — i.e. the image carries an arbitrary embedded ICC
profile — the export **fails with a structured error** naming the reason and suggesting
either converting to a bundled profile first or turning linear-light resampling off.

**Alternatives rejected.**

- _Resample in linear sRGB regardless._ This silently clips anything outside the sRGB
  gamut for wide-gamut sources — a fabricated result presented as a colour-managed one.
- _Apply the sRGB inverse EOTF to everything._ Same problem, plus it is wrong for any
  source whose TRC is not sRGB's (ProPhoto γ1.8, Rec.2020, Adobe-compatible γ2.2).
- _Skip linearisation and warn._ The setting would then be decorative.

**Consequence.** Untagged, CICP-tagged and built-in-profile images (the common web and
camera cases) get linear-light resampling; embedded-profile images get a clear refusal
instead of a quiet approximation. Lifting this needs a linear-twin builder that reads the
colorant and white-point tags out of an arbitrary matrix-shaper profile; that is tracked
as a follow-up, not as a silent fallback.

## 3 · Codec adapters reach the pipeline through a provider, not through `Env`

**Decision.** `do_pipeline::provider::CodecProvider` is a trait; every internal function
takes `&dyn CodecProvider`; the public entry points obtain one from
`provider::resolve(native_dir, limits)`, which returns the process-wide provider installed
by `provider::install` or builds a `DoCodecsProvider` over the invocation's native bundle.

**Why.** `Env` is a fixed contract with `do-worker` (workstream C) and cannot grow a field
unilaterally; and the pipeline's own guarantees — operation order, sample preservation,
orientation applied once, metadata rewriting, verification — must be testable without a
native bundle or a finished codec registry. The tests install named `Fake*` adapters,
confined to `#[cfg(test)]`.

**Consequence.** `verify` asks the provider for a decoder that is _not_ the encoding
engine. When this build has only one decoder for the destination format, verification
reports `NotVerified` with that exact reason rather than claiming an independent check.

## 4 · `Box` resampling is a reduction only

libvips implements box/area averaging as `shrink`, which cannot enlarge. Rather than
substituting another kernel (which the brief forbids), `ResampleKernel::Box` with an
enlarging target returns `UnsupportedByEngine` naming the constraint. Every other kernel
maps to a libvips `resize` kernel nickname and an unknown nickname is rejected by libvips
itself, so a kernel this build lists is a kernel the engine really implements.
