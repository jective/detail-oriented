# ADR 0002 — Dependency and license plan

**Status:** accepted (2026-09-07). Versions verified against crates.io, npm and GitHub
releases on this date; see `third_party/native-manifest.json`, `Cargo.lock`, `pnpm-lock.yaml`.

> **Amended 2026-09-08 — see [ADR 0006](0006-verified-licence-audit-and-corresponding-source.md).**
> The tables below were written _before_ the native tree existed and describe intended
> integrations. ADR 0006 records the audit of what is actually in `native/dist`, and it
> corrects three things stated here:
>
> 1. **libvips is shipped as GPL-3.0-or-later, not LGPL-2.1-or-later.** The `build-win64-mxe`
>    "all" bundle links libimagequant (GPL-3 option) and FFTW (GPL-2+), and contains Poppler
>    (GPL-2+). The combination is GPL-3.0-or-later as a whole.
> 2. **Several bundled components are dual-licensed and only one option is GPL-3 compatible.**
>    cairo (LGPL-2.1-only, not MPL-1.1), LibRaw (LGPL-2.1-only, not CDDL-1.0), Zstandard
>    (BSD-3-Clause, not GPL-2.0-only), FreeType (FTL, not GPL-2.0-or-later). The choice is now
>    recorded per component in `third_party/license-sources.json`.
> 3. **The HEIC and Jpegli gates below are resolved.** Both helper sets are built, verified and
>    round-tripped on this machine; the evidence is in `target/native-logs/*.json` and
>    `docs/dev/status-2026-09.md`. The version column here says "4.x / 1.0.x" for x265/libde265; the
>    actual pins are **x265 4.1** and **libde265 1.1.2**.
>
> `deny.toml` as written here did not parse under cargo-deny 0.20 (invalid SPDX identifier
> `Zlib-acknowledgement`, invalid `highlight` value, and the removed `[licenses] deny` key);
> ADR 0006 §7 records the fixes. `cargo deny check licenses` now passes.

## Application license

GPL-3.0-or-later for all original code (`LICENSE`). No noncommercial clause.

## Engines and how they enter the build

| Purpose                                                                         | Component                                  | Version                          | License (as bundled)                                                 | Integration                                 |
| ------------------------------------------------------------------------------- | ------------------------------------------ | -------------------------------- | -------------------------------------------------------------------- | ------------------------------------------- |
| Broad decode, geometry, TIFF/GIF/WebP-anim save, AVIF via libheif+aom, JXL load | libvips (build-win64-mxe "all")            | 8.18.6                           | LGPL-2.1-or-later; bundle includes GPL-compatible deps (see notices) | runtime-loaded DLL (`do-vips`)              |
| JPEG encode (trellis, scans)                                                    | MozJPEG via `mozjpeg-sys`                  | 2.2.3 (mozjpeg 4.1.x)            | IJG AND Zlib AND BSD-3-Clause                                        | static, in worker                           |
| JPEG encode (distance, XYB, adaptive quant)                                     | Jpegli (google/jpegli, pinned commit)      | see native-manifest              | BSD-3-Clause                                                         | helper exe (built from source)              |
| PNG optimise                                                                    | `oxipng` (+ `zopfli` feature)              | 10.2.1 / 0.8.3                   | MIT / Apache-2.0                                                     | in worker                                   |
| Palette quantisation                                                            | `imagequant` (libimagequant Rust)          | 4.4.1                            | **GPL-3.0-or-later** (selected option)                               | in worker                                   |
| WebP                                                                            | `libwebp-sys` (libwebp 1.6.x vendored)     | 0.14.4                           | MIT crate; libwebp BSD-3-Clause + patent grant                       | static, in worker                           |
| AVIF encode/decode                                                              | libavif tools (aom enc, dav1d dec, libyuv) | 1.4.2                            | BSD-2-Clause; aom BSD-2 + AOM patent license; dav1d BSD-2            | helper exe                                  |
| JPEG XL                                                                         | `jpegxl-rs`/`jpegxl-sys` → bundle libjxl   | 0.15.0/0.13.0 → 0.12.0           | crate **GPL-3.0-or-later**; libjxl BSD-3-Clause                      | dynamic, in worker                          |
| JPEG XL independent decode                                                      | `jxl-oxide`                                | 0.12.6                           | MIT OR Apache-2.0                                                    | in worker                                   |
| HEIC (HEVC)                                                                     | libheif + x265 + libde265                  | 1.23.4 / 4.x / 1.0.x             | LGPL-3.0 / **GPL-2.0-or-later** / LGPL-3.0                           | helper exe (built from source) — see gating |
| Colour                                                                          | `lcms2` (LittleCMS 2.16+ vendored)         | 6.2.0                            | MIT                                                                  | static, in worker                           |
| SVG                                                                             | `resvg`/`usvg`/`tiny-skia`/`fontdb`        | 0.48.1                           | Apache-2.0 OR MIT                                                    | in worker                                   |
| APNG/PNG 16-bit                                                                 | `png`                                      | 0.18.1                           | MIT OR Apache-2.0                                                    | in worker                                   |
| GIF/BMP/ICO/QOI/TGA/PNM                                                         | `image`, `gif`, `ico`, `qoi`               | 0.25.10 / 0.14.2 / 0.5.0 / 0.4.1 | MIT/Apache-2.0                                                       | in worker                                   |
| PSD composite                                                                   | `psd`                                      | 0.3.5                            | MIT/Apache-2.0                                                       | in worker                                   |
| Metrics                                                                         | libjxl `ssimulacra2`, `butteraugli_main`   | 0.12.0                           | BSD-3-Clause                                                         | helper exe                                  |
| Metadata                                                                        | `img-parts`, `little_exif`, `kamadak-exif` | 0.4.0 / 0.6.23 / 0.6.1           | MIT/Apache-2.0                                                       | in worker                                   |
| Shell                                                                           | Tauri 2                                    | 2.11.5                           | Apache-2.0 OR MIT                                                    | main                                        |

Rejected: `zenjpeg` (AGPL-3.0-only OR commercial — AGPL is not what the owner accepted and
its network clause is inappropriate for a desktop GPL app); `libvips` Rust crate (does not
compile on MSVC; ADR 0001); Adobe ICC profiles (no redistribution right).

## Compatibility reasoning

- GPL-3.0-or-later application code may link LGPL-2.1+/LGPL-3.0, MIT, BSD, Apache-2.0,
  MPL-2.0 (file-level copyleft, compatible with GPL-3 secondary license), and GPL-2.0-or-later
  (upgrades to GPL-3). x265 is GPL-2.0-or-later → compatible. `imagequant` and `jpegxl-rs`
  are GPL-3.0-or-later → compatible.
- **Incompatible if present:** GPL-2.0-_only_ code. Audit of the libvips bundle
  (`versions.json`) shows no GPL-2.0-only component; libde265 is LGPL-3.0; OpenEXR BSD;
  ImageMagick Apache-2.0-style (ImageMagick License); poppler is GPL-2.0-or-later
  (compatible) — poppler is unused by this app but ships in the bundle and its notice is
  included. `cargo deny` runs in CI with an allow-list.
- LGPL obligation (libvips, libde265, libheif): satisfied by dynamic linking / separate
  process + shipping corresponding source and build scripts (`scripts/native/*`) so users can
  relink. Recorded in `third_party/THIRD-PARTY-NOTICES.md`.
- **HEVC patents** are a separate matter from copyright compliance and are documented in
  docs/user/heic.md; GPL acceptance does not make HEIC encoding royalty-free.

## Gating rules

An encoder is _gated_ only for a named, unresolved constraint. At the time of writing:

- **HEIC encode/decode**: gated until the libheif+x265+libde265 helper builds and passes the
  round-trip tests on this machine (constraint: no prebuilt HEVC-enabled libheif exists for
  Windows; the libvips bundle deliberately omits x265/libde265). Status is tracked in
  `docs/dev/native-deps.md` and reflected live by the capability registry.
- **Jpegli**: gated until the `cjpegli` helper builds from source (libjxl ≥0.11 no longer
  ships it). Same tracking.
