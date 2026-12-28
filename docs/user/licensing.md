# Licensing

## DetailOriented Pro is free software

DetailOriented Pro is licensed under the **GNU General Public License, version 3 or (at your
option) any later version**. The full text is in `LICENSE.txt` in the installation directory.

That means you may:

- **use it for anything**, including commercial work, with no restriction and no fee;
- **study** how it works, because the source is available;
- **share** it — give copies to anyone;
- **change** it and share your changes, provided you pass on the same freedoms.

There is no "personal use only" clause, no non-commercial clause, no seat limit and no
activation.

## Your right to the source code

If you have a DetailOriented Pro binary, you are entitled to the complete corresponding source
for that exact build — the application's own source, our modifications to third-party
components, and the scripts and settings used to compile it.

Whoever gave you the binary is obliged to make that available. It is published as
`detailoriented-pro-<version>-corresponding-source.tar.gz` alongside each release, with a
`.sha256` checksum. If you received a binary without it, ask the person who gave it to you.

The archive's `SOURCES.md` explains how to rebuild everything and, in particular, how to
replace an individual library with your own version.

## What is inside, and what it is licensed under

The application bundles a substantial amount of other free software. The complete list — every
component, its exact version, its licence, how it is linked, and the verbatim licence text — is
in **`THIRD-PARTY-NOTICES.md`** in the installation directory. The headline items:

| What it does                                        | Component                                                  | Licence                                                                          |
| --------------------------------------------------- | ---------------------------------------------------------- | -------------------------------------------------------------------------------- |
| Broad image decoding, geometry, many output formats | libvips and its bundled dependencies                       | LGPL-2.1-or-later; the bundle **as distributed** is GPL-3.0-or-later (see below) |
| JPEG encoding                                       | MozJPEG, Jpegli                                            | IJG / BSD-3-Clause                                                               |
| PNG optimisation                                    | OxiPNG, Zopfli, libpng, zlib                               | MIT / Apache-2.0 / libpng / Zlib                                                 |
| Palette quantisation                                | libimagequant                                              | GPL-3.0-or-later                                                                 |
| WebP                                                | libwebp                                                    | BSD-3-Clause (+ patent grant)                                                    |
| AVIF                                                | libavif, libaom, dav1d, libyuv                             | BSD-2/3-Clause (+ AOM patent licence)                                            |
| JPEG XL, and the quality metrics                    | libjxl (`cjxl`, `djxl`, `ssimulacra2`, `butteraugli_main`) | BSD-3-Clause                                                                     |
| HEIC                                                | libheif, x265, libde265                                    | LGPL-3.0-or-later / **GPL-2.0-or-later** / LGPL-3.0-or-later                     |
| Colour management                                   | Little CMS                                                 | MIT                                                                              |
| SVG                                                 | resvg                                                      | Apache-2.0 OR MIT                                                                |
| Application shell                                   | Tauri 2                                                    | Apache-2.0 OR MIT                                                                |

**Note on libvips:** the libvips libraries shipped here link libimagequant (used under its GPL
option) and FFTW, so the shipped libvips binaries are **GPL-3.0-or-later as a whole**, even
though libvips' own code is LGPL. This is compatible with the application and does not restrict
your use in any way; it is stated because describing those files as "LGPL only" would be wrong.

## Replacing a bundled library (LGPL rights)

Several bundled libraries are under the Lesser GPL, which specifically guarantees you the right
to use a modified version of them.

- Libraries that ship as separate `.dll` files in the installation's `native/` folder — libvips,
  GLib, cairo, Pango, librsvg, libexif, FriBidi, LibRaw, OpenSlide — can simply be **replaced**.
  Build your version and overwrite the file. The application loads them by name from that
  folder; nothing needs to be recompiled.
- The HEIC helpers (`heif-enc.exe`, `heif-dec.exe`, `heif-info.exe`) have libheif and libde265
  compiled _into_ them, so replacing those means rebuilding the helper. The corresponding-source
  archive contains those libraries at the exact revision used, with the build script and every
  compiler flag, so you can rebuild the helper from a modified library and drop the result into
  `native/`.

## Patents are a separate matter

Software patents are not addressed by any copyright licence, and this product's free-software
licensing does **not** grant you patent rights.

This matters most for **HEIC**: the HEVC coding it uses is covered by patents administered by
several licensing pools. Accepting the GPL does not make HEIC encoding royalty-free. If you
publish or sell HEVC-encoded content, or ship a product that encodes it, take your own legal
advice. See [`heic.md`](heic.md) for the detail, and for royalty-free alternatives (AVIF, JPEG
XL, WebP) that this application also produces.

AVIF and WebP ship with explicit patent grants from their sponsors, reproduced in
`THIRD-PARTY-NOTICES.md`.

## Attribution

Portions of this software are copyright © The FreeType Project (<https://freetype.org>). All
rights reserved. _(The FreeType Licence requires this credit; here it is.)_

This software is based in part on the work of the Independent JPEG Group.

## No warranty

As the GPL says, in capitals and at length: this program is distributed in the hope that it
will be useful, **but without any warranty**, without even the implied warranty of
merchantability or fitness for a particular purpose. See sections 15 and 16 of `LICENSE.txt`.

## Questions

Full details: `THIRD-PARTY-NOTICES.md` in the installation directory. For a source request or a
licensing question, use the project's issue tracker.
