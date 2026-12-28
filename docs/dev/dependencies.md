# Dependencies — what is pinned, and why

Every version in this project is exact. `Cargo.toml` uses `=` requirements, `package.json` uses
bare versions (no `^`/`~`), and every native component is pinned by SHA-256 or by git commit.
This page says _why_ each choice was made; the _licence_ consequences are in
[`licensing.md`](licensing.md) and [ADR 0006](../adr/0006-verified-licence-audit-and-corresponding-source.md).

Pin files: `Cargo.lock`, `pnpm-lock.yaml`, `third_party/native-manifest.json`,
`third_party/tools-manifest.json`.

## Why exact pins

1. A codec's output must be a function of the settings and the input, not of when the build
   ran. A silent patch bump can change bytes, quality metrics and file sizes.
2. The corresponding-source archive must correspond to a specific binary. A floating version
   makes that impossible to state truthfully.
3. Native components are hash-pinned so a compromised or replaced upstream artifact fails the
   build instead of shipping.

## Toolchain

| Tool                 | Version                    | Why                                                                                                       |
| -------------------- | -------------------------- | --------------------------------------------------------------------------------------------------------- |
| Rust                 | 1.96.0 (MSVC)              | the toolchain the workspace was developed and tested on; CI pins the same                                 |
| Tauri                | 2.11.5 (CLI 2.11.4)        | Tauri 2 for the WebView2/WKWebView shell, capability-scoped IPC and sidecar support                       |
| Node                 | 24                         | current LTS-track runtime for Vite 7                                                                      |
| pnpm                 | 9.15.4                     | lockfile format and virtual store layout the licence sweep reads                                          |
| MSVC                 | VS 2026 Build Tools, 14.51 | located with `vswhere`; not pinned to a toolset version, but the `cl` banner is recorded in the build log |
| CMake / Ninja / NASM | 4.4.3 / 1.13.2 / 2.16.03   | portable, hash-pinned, installed under `tools/` by `bootstrap-tools.ps1`; build-time only                 |

## Imaging engines

| Purpose                                                   | Component                                              | Version                          | Integration                    | Why this one                                                                                                                                                                                                                            |
| --------------------------------------------------------- | ------------------------------------------------------ | -------------------------------- | ------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Broad decode, geometry, TIFF/GIF/WebP-anim save, JXL load | libvips                                                | 8.18.6                           | runtime-loaded DLL (`do-vips`) | one mature engine for the long tail of formats; the "all" bundle brings ImageMagick, OpenSlide, RAW and OpenEXR without a build of our own. The Rust `libvips` crate does not compile on MSVC (ADR 0001), hence a hand-written adapter. |
| JPEG encode (trellis, custom scans)                       | MozJPEG via `mozjpeg-sys`                              | 2.2.3                            | static, in `do-worker`         | the reference for size-optimised baseline/progressive JPEG                                                                                                                                                                              |
| JPEG encode (distance, XYB, adaptive quant)               | Jpegli                                                 | commit `031a0077`                | helper `.exe`                  | measurably better at the same size than MozJPEG at low distances; no release tags exist, so a commit pin is the only option                                                                                                             |
| PNG optimise                                              | `oxipng` + `zopfli`                                    | 10.2.1 / 0.8.3                   | in `do-worker`                 | pure-Rust, deterministic, with a real Zopfli mode                                                                                                                                                                                       |
| Palette quantisation                                      | `imagequant`                                           | 4.4.1                            | in `do-worker`                 | required by the brief as the standard quantizer; used under its GPL-3.0-or-later option                                                                                                                                                 |
| WebP                                                      | `libwebp-sys` (libwebp 1.6.x vendored)                 | 0.14.4                           | static, in `do-worker`         | the reference encoder; vendored so there is no system dependency                                                                                                                                                                        |
| AVIF                                                      | libavif tools (aom encoder, dav1d decoder, libyuv)     | 1.4.2                            | helper `.exe`                  | aom is the quality reference for encoding and dav1d the fast reference for decoding. A second AV1 encoder (`rav1e`/`ravif`) is **banned** in `deny.toml`: it would double the surface without a tested benefit.                         |
| JPEG XL                                                   | `jpegxl-rs` / `jpegxl-sys` against the bundle's libjxl | 0.15.0 / 0.13.0 → libjxl 0.12.0  | dynamic, in `do-worker`        | the reference implementation; the same libjxl the bundle already ships, so there is one JXL in the product                                                                                                                              |
| JPEG XL independent decode                                | `jxl-oxide`                                            | 0.12.6                           | in `do-worker`                 | an independent decoder for verifying our own output rather than round-tripping through the same library                                                                                                                                 |
| HEIC (HEVC)                                               | libheif + x265 + libde265                              | 1.23.4 / 4.1 / 1.1.2             | helper `.exe`                  | the only viable HEVC path; no prebuilt HEVC-enabled libheif exists for Windows                                                                                                                                                          |
| Colour                                                    | `lcms2` (LittleCMS vendored)                           | 6.2.0                            | static, in `do-worker`         | the reference CMM; also present as a DLL in the libvips bundle                                                                                                                                                                          |
| SVG                                                       | `resvg` / `usvg` / `tiny-skia`                         | 0.48.1                           | in `do-worker`                 | pure Rust, no system font/GTK stack; librsvg ships in the bundle but is not the path we use                                                                                                                                             |
| APNG / 16-bit PNG                                         | `png`                                                  | 0.18.1                           | in `do-worker`                 | full control over bit depth and APNG frames                                                                                                                                                                                             |
| GIF / BMP / ICO / QOI / TGA / PNM                         | `image`, `gif`, `ico`, `qoi`                           | 0.25.10 / 0.14.2 / 0.5.0 / 0.4.1 | in `do-worker`                 | small, well-tested readers for the simple formats                                                                                                                                                                                       |
| PSD composite                                             | `psd`                                                  | 0.3.5                            | in `do-worker`                 | composite extraction without ImageMagick                                                                                                                                                                                                |
| Metrics                                                   | libjxl `ssimulacra2`, `butteraugli_main`               | 0.12.0                           | helper `.exe`                  | the reference implementations; using the upstream binaries avoids re-implementing a metric                                                                                                                                              |
| Metadata                                                  | `img-parts`, `little_exif`, `kamadak-exif`             | 0.4.0 / 0.6.23 / 0.6.1           | in `do-worker`                 | container surgery, EXIF write, EXIF read respectively                                                                                                                                                                                   |

## Frontend

| Package                          | Version                  | Why                                                                                                        |
| -------------------------------- | ------------------------ | ---------------------------------------------------------------------------------------------------------- |
| React / React DOM                | 19.2.8                   | concurrent rendering for a queue that must stay responsive at 10 000 entries                               |
| Radix UI primitives              | see `package.json`       | accessible, unstyled primitives — keyboard and screen-reader behaviour is a requirement, not a polish item |
| `@tanstack/react-virtual`        | 3.14.10                  | virtualised queue; bounded DOM regardless of queue length                                                  |
| `zustand`                        | 5.0.15                   | small store without a context-provider tree                                                                |
| `react-resizable-panels`         | 4.12.4                   | the three-pane layout                                                                                      |
| Tailwind CSS                     | 4.3.3                    | utility styling with no runtime                                                                            |
| Vite                             | 7.3.6                    | dev server and production bundle                                                                           |
| Vitest + Testing Library + jsdom | 4.1.11 / 16.3.3 / 30.0.1 | component tests; **not** a substitute for native IPC tests                                                 |
| TypeScript                       | 5.9.3                    | `exactOptionalPropertyTypes` and `strict` are on                                                           |

All 319 JS packages (73 shipped, 246 build-time) are permissive or weak copyleft; the sweep is
regenerated by `scripts/licenses/gen-notices.ps1`, which fails if an identifier appears outside
its reviewed allow-list.

## Banned dependencies (`deny.toml`)

| Crate                    | Reason                                                                        |
| ------------------------ | ----------------------------------------------------------------------------- |
| `openssl`, `openssl-sys` | an offline desktop app must not grow a TLS/crypto stack                       |
| `rav1e`, `ravif`         | a second AV1 encoder; AVIF comes from the pinned libavif/aom tools (ADR 0002) |
| `libvips`                | does not build on MSVC; `do-vips` is the hand-written adapter (ADR 0001)      |

`[sources]` additionally forbids git dependencies entirely: every crate must come from
crates.io so the lockfile is auditable and the corresponding-source archive is complete.

## Bumping something

```powershell
# Rust
cargo update -p <crate> --precise <version>
cargo deny check licenses
pwsh scripts/licenses/gen-notices.ps1

# JS
pnpm add -E <pkg>@<version>            # -E: exact, never a range
pwsh scripts/licenses/gen-notices.ps1

# a native pin
#   1. edit third_party/native-manifest.json (url + sha256, or ref + commit)
#   2. pwsh scripts/fetch-native.ps1      (or scripts/native/build-all.ps1)
#   3. pwsh scripts/native/verify-native.ps1
#   4. update third_party/license-sources.json if the licence or component set changed
#   5. pwsh scripts/licenses/fetch-license-texts.ps1 -Strict
#   6. pwsh scripts/licenses/gen-notices.ps1
```

CI fails if step 3 or step 6 was skipped.

## Known bump candidates

- **x265 4.1 → 4.2.** Tag 4.2 (2026-04-19) contains upstream's own CMake 4 policy fix, which
  we currently carry as `third_party/patches/x265-0001-*.patch`. Bumping removes the patch.
- **Jpegli.** Pinned to a `main` commit because upstream publishes no tags. Re-pin
  deliberately, never automatically, and re-run the round-trip verification.
