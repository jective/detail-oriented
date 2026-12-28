# Native dependencies

Everything DetailOriented Pro needs that is not a Rust crate or an npm package: where it comes
from, how it is pinned, how to rebuild it, and what is verified.

Sources of truth:

- [`third_party/native-manifest.json`](../../third_party/native-manifest.json) — every URL,
  SHA-256, git commit, patch and produced-binary hash
- [`third_party/tools-manifest.json`](../../third_party/tools-manifest.json) — the portable
  build toolchain (build-time only, never redistributed)
- [`third_party/license-sources.json`](../../third_party/license-sources.json) — the licence audit
- `target/native-logs/` — every build and verification log from the last run

## Layout

```
native/win-x64/bin/        libvips DLLs + vips-modules-8.18 + every helper executable
native/win-x64/lib/        MSVC import libraries, renamed to what rustc expects
native/win-x64/include/    headers (reference / bindgen audits)
native/win-x64/licenses/   licence texts extracted from the archives that produced the binaries
native/dist/               the runtime payload the Tauri bundler ships (bin/ + licenses/)
```

`native/` is gitignored. `.cargo/config.toml` points `DO_NATIVE_DIR` and `DEP_JXL_LIB` at it.

## Two ways in

### A. Prebuilt, pinned by SHA-256 — `scripts/fetch-native.ps1`

| Component                                                                             | Version | Why prebuilt                                                                                                                  |
| ------------------------------------------------------------------------------------- | ------- | ----------------------------------------------------------------------------------------------------------------------------- |
| libvips (`build-win64-mxe`, "all" variant)                                            | 8.18.6  | Building libvips and its ~40 dependencies on Windows is a project in itself; upstream publishes a maintained, complete bundle |
| libjxl reference tools (`cjxl`, `djxl`, `jxlinfo`, `ssimulacra2`, `butteraugli_main`) | 0.12.0  | official static Windows build                                                                                                 |
| libavif tools (`avifenc`, `avifdec`)                                                  | 1.4.2   | official Windows build, aom encoder + dav1d decoder                                                                           |

The libjxl artifact uses Deflate64, which Windows' bundled `bsdtar` cannot read, so the script
fetches the official 7-Zip console extractor (`7zr.exe`, itself hash-pinned) and uses the `.7z`.

### B. Built from source — `scripts/native/build-*.ps1`

Only where no usable official Windows x64 binary exists.

| Component                            | Pin                                               | Why we build it                                                                    |
| ------------------------------------ | ------------------------------------------------- | ---------------------------------------------------------------------------------- |
| Jpegli (`cjpegli`, `djpegli`)        | commit `031a0077f5799a6041004267fc12b956c1f52a20` | google/jpegli publishes no tags or releases; libjxl ≥ 0.11 no longer ships cjpegli |
| libheif                              | `v1.23.4`                                         | no prebuilt HEVC-enabled libheif exists for Windows                                |
| x265                                 | `4.1` (X265_BUILD 215)                            | the HEVC encoder; the libvips bundle deliberately omits it                         |
| libde265                             | `v1.1.2`                                          | the HEVC decoder; likewise omitted                                                 |
| libjpeg-turbo, libpng, libtiff, zlib | `3.2.0`, `v1.6.58`, `v4.7.2`, `v1.3.2`            | I/O for the HEIC helper; libtiff is not optional (see below)                       |

Everything is `/MT` (static CRT) and statically linked, so the five helper executables import
**only `kernel32.dll`** — asserted with `dumpbin /dependents` at the end of every build.

```powershell
pwsh scripts/native/bootstrap-tools.ps1   # portable cmake 4.4.3, ninja 1.13.2, nasm 2.16.03
pwsh scripts/native/build-all.ps1         # Jpegli + HEIC, ~20-40 min
pwsh scripts/native/verify-native.ps1     # hashes, payload, identity, linkage
```

MSVC itself is not downloaded: `common.ps1` finds it with `vswhere`, runs `vcvars64.bat` and
imports the environment. The build refuses to start without it.

## Reproducibility

- Every source is a **git checkout at an exact commit SHA**, verified after checkout — never a
  branch, never "latest".
- Every downloaded archive is verified against a recorded SHA-256 **before** it is unpacked;
  a mismatch deletes the file and aborts.
- Every produced binary's SHA-256 is written back into `native-manifest.json`
  (`built_from_source[].outputs[]`), and `verify-native.ps1` checks the tree against it.
- Patches live in `third_party/patches/` and are applied idempotently (a patch that reverse-
  applies cleanly is treated as already applied).

**These builds are not bit-for-bit reproducible across machines.** MSVC embeds a build
timestamp and a PDB signature, so the same source on a different toolchain version produces a
different hash. The manifest records what _this_ machine produced; the CI job
(`.github/workflows/native-helpers.yml`) reports a hash difference rather than silently
accepting one, and re-pinning is a deliberate, reviewed action.

## Patches we apply

### `jpegli-0001-bundled-libpng-zlib-include-dirs.patch`

`JPEGLI_BUNDLE_LIBPNG=ON` sets `ZLIB_INCLUDE_DIR`/`ZLIB_LIBRARY` to placeholder strings
(`bing_bong_dir` / `bing_bong_lib`) so libpng's `find_package(ZLIB REQUIRED)` succeeds without
searching. libpng then propagates those placeholders into `scripts/cmake/genout.cmake`, whose
`pnglibconf` generation step compiles with `-I<placeholder>` and fails under MSVC with
`Cannot open include file: 'zlib.h'`. The patch substitutes the real bundled zlib source and
build directories. Upstream only exercises this path for Emscripten/MSan builds, which is why
it went unnoticed.

### `x265-0001-cmake4-policy-backport-from-4.2.patch`

x265 4.1 calls `cmake_policy(SET CMP0025 OLD)` and `cmake_policy(SET CMP0054 OLD)`; CMake 4.x
removed `OLD` support for both, so tag 4.1 cannot configure with the pinned CMake 4.4.3. The
patch is a backport of upstream's own fix in tag 4.2 (commit `e444744c`). **Bumping the pin to
x265 4.2 would remove the need for this patch and is the recommended next step.**

## Non-obvious build facts (all verified 2026-09-07/08)

- **libtiff is mandatory for libheif 1.23.4.** `examples/heif_enc.cc` declares a
  `std::shared_ptr<TiledTiffReader>` outside its `#if HAVE_LIBTIFF` guard (line 2273), so
  linking `heif-enc` fails with an unresolved `TiledTiffReader::TiffCloser::operator()`
  without it. Enabling libtiff both fixes the link and gives real TIFF input.
- **libde265 needs `-DLIBDE265_STATIC_BUILD`.** `de265.h` declares every entry point
  `__declspec(dllimport)` on Windows unless that macro is defined, and libheif's `FindLIBDE265`
  does not define it; without it, linking fails with 23 unresolved `__imp_de265_*` symbols.
- **x265 multilib.** 10-bit and 12-bit libraries are built with `EXPORT_C_API=OFF` (putting
  them in the `x265_10bit`/`x265_12bit` namespaces), the 8-bit library is rebuilt with
  `LINKED_10BIT`/`LINKED_12BIT`, and the three archives are merged with `lib.exe`. Every
  depth-dependent switch is passed on every configure so a stale CMake cache cannot leak
  `LINKED_10BIT=ON` into a plain 8-bit rebuild.
- **MSVC keeps the target name.** x265's static library is `x265-static.lib`, not `x265.lib`
  (`OUTPUT_NAME` applies on non-MSVC only). Static library names differ per project on Windows
  (`zs.lib`, `libpng16_static.lib`, `jpeg-static.lib`), so the build script aliases them to the
  plain names CMake's Find modules expect.
- **`heif-enc` does not permute arguments.** Every option must precede the input filename.
  `heif-enc in.png -o out.heic -q 50` silently falls through to the JPEG loader and fails with
  "Can not load JPEG input image". Input format is chosen by **file extension only**.
- **`cjpegli`/`djpegli` have no `--version` flag.** Identity is established by the pinned
  commit plus the usage banner; `verify-native.ps1` probes `-h` for `Max. butteraugli distance`.

## What the HEIC helper can and cannot do

Configured in `build-heif.ps1`; everything not listed is explicitly `OFF`, and dynamic plugin
loading is disabled (`ENABLE_PLUGIN_LOADING=OFF`) so the helper cannot pick up a codec from the
host machine.

| Role        | Plugin     | Version                    |
| ----------- | ---------- | -------------------------- |
| HEIC encode | `x265`     | 4.1, 8/10/12-bit           |
| HEIC decode | `libde265` | 1.1.2                      |
| JPEG in/out | `jpeg`     | libjpeg-turbo 3.2.0        |
| PNG in/out  | built in   | libpng 1.6.58 + zlib 1.3.2 |
| TIFF in     | built in   | libtiff 4.7.2              |

Exposed x265 parameters, verbatim from `heif-enc -e x265 -P`:

```
quality,        default=50,     [0;100]
lossless,       default=false
preset,         default=slow,   { ultrafast,superfast,veryfast,faster,fast,medium,slow,slower,veryslow,placebo }
tune,           default=ssim,   { psnr,ssim,grain,fastdecode }
tu-intra-depth, default=2,      [1;4]
complexity,                     [0;100]
chroma,         default=420,    { 420,422,444 }
```

**Gated:** `WITH_LIBSHARPYUV=OFF`. Sharp-YUV chroma downsampling would need a separate libwebp
build for the helper. Named constraint; standard downsampling is used instead.

**AVIF is not produced by this helper** (`WITH_AOM_*=OFF`, `WITH_DAV1D=OFF`, `WITH_RAV1E=OFF`,
`WITH_SvtEnc=OFF`): AVIF comes from the pinned libavif tools, so there is exactly one AV1 stack
in the product.

## libvips bundle facts

From `native/win-x64/licenses/libvips-bundle-versions.json` (libvips 8.18.6, "all" variant):

- `heifsave` supports **av1 only** — `hevc` returns "Unsupported compression". HEIC encoding is
  the helper's job, not libvips'.
- `heifload` decodes AVIF via aom. No libde265/x265 in the bundle.
- libjxl 0.12.0, mozjpeg-based `libjpeg-62.dll`, lcms 2.19.1, ImageMagick 7.1.2-30 (`magickload`
  for PSD and friends), libraw 0.22.2, OpenEXR 3.1.13, OpenJPEG 2.5.4.
- **Only four vips modules ship**: `vips-jxl.dll`, `vips-magick.dll`, `vips-openslide.dll`,
  `vips-poppler.dll`. Anything expected from a module that is not there will not load.
- **Licence consequence:** the bundle links libimagequant (GPL-3.0-or-later option) and FFTW
  (GPL-2.0-or-later), so the shipped DLL set is GPL-3.0-or-later as a whole. See ADR 0006 §2.

## Verification

`pwsh scripts/native/verify-native.ps1 [-Json] [-NoRun] [-NoDumpbin]` checks:

1. every downloaded archive against its pinned SHA-256;
2. every built helper against the hash recorded in the manifest;
3. that `native/dist` contains the whole payload and agrees byte-for-byte with
   `native/win-x64/bin`;
4. that each helper runs and reports the version claimed for it;
5. that no helper imports a non-system DLL.

Last local run (2026-09-08): **55 ok, 1 skipped, 0 failed** — the skip is the optional LLVM
toolchain, which is not downloaded because every component builds with MSVC.

## macOS and Linux

`scripts/fetch-native.sh` compiles every engine from the pinned sources in the `unix` block of
`native-manifest.json`, plus Jpegli, x265, libde265 and libheif from the same commits as Windows.

- Everything is linked statically into libvips and the helper programs, so the bundle is one
  libvips, three libjxl libraries (the app also links libjxl), the helpers, and on macOS GLib.
- libvips has no HEVC support, as on Windows; only the `heif-*` helpers contain x265.
- Linux uses the system GLib, because WebKitGTK loads it into the same process.
- Libraries find each other by rpath (`@loader_path`, `$ORIGIN`). The app and worker find libjxl
  through the rpaths set in their `build.rs`.
- The Windows bundle's PDF, DICOM, FITS, camera-raw and similar loaders are left out: the app does
  not use them.
- There is no universal macOS build. Intel Macs would need a second native tree.
