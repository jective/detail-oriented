# Licensing — what a distributor must do

DetailOriented Pro is **GPL-3.0-or-later** and redistributes GPL and LGPL native libraries.
This page is the operational checklist. The full analysis is in
[`third_party/THIRD-PARTY-NOTICES.md`](../../third_party/THIRD-PARTY-NOTICES.md) and
[ADR 0006](../adr/0006-verified-licence-audit-and-corresponding-source.md); the user-facing
summary is [`docs/user/licensing.md`](../user/licensing.md).

## The short version

If you hand someone a DetailOriented Pro installer, you must also make available:

1. the **complete corresponding source** for that exact build,
2. the **licence texts** of everything inside it, and
3. for the LGPL parts, enough information to **rebuild and relink** them.

All three come out of one command.

## Producing the release licence artifacts

```powershell
# 1. Refresh the notices from the three real dependency graphs (Cargo, pnpm, native).
pwsh scripts/licenses/fetch-license-texts.ps1 -Strict
pwsh scripts/licenses/gen-notices.ps1

# 2. Build the corresponding-source archive for the commit you are releasing.
pwsh scripts/release/package-corresponding-source.ps1
#    -> target/release-artifacts/detailoriented-pro-<version>-corresponding-source.tar.gz
#       plus a .sha256 sidecar
```

Ship the `.tar.gz` **beside the installer**, in the same place, at the same time. GPL v3 §6
also permits a written offer valid for three years, but publishing the archive next to the
binary is simpler and is what CI does.

## What is inside the archive

| Path         | What it is                                                                                                                                                                       |
| ------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `app/`       | the application at the released commit, with its build scripts, pins, lock files and patches                                                                                     |
| `notices/`   | every licence text, plus `THIRD-PARTY-NOTICES.md`                                                                                                                                |
| `upstream/`  | the source of every native component we compile (with our patches applied), of every library in the Windows libvips bundle and the recipe that built it, and of every Rust crate |
| `SOURCES.md` | where each file came from, and how to rebuild and relink                                                                                                                         |
| `SHA256SUMS` | checksum of every file                                                                                                                                                           |

The Windows libjxl and libavif command-line tools are unmodified upstream binaries under permissive
licences; `SOURCES.md` links to their releases.

## The three copyleft situations, and how each is satisfied

### 1. LGPL libraries shipped as replaceable DLLs

libvips, GLib, cairo, Pango, librsvg, libexif, FriBidi, LibRaw, OpenSlide, the bundle's
libheif, proxy-libintl.

On Windows they live in the installation's `native/` folder as ordinary DLLs, loaded by name. A user who
wants a modified version builds it and overwrites the file — no relink of the application is
needed. That is LGPL-2.1 §6(b) / LGPL-3.0 §4(d)(0). Do not repackage these into a single
statically-linked blob without re-reading this section.

### 2. LGPL libraries statically linked into helper executables

libheif 1.23.4 and libde265 1.1.2 are compiled **into** `heif-enc.exe`, `heif-dec.exe` and
`heif-info.exe` (a `/MT` static build whose only import is `kernel32.dll`).

Static linking means §4(d)(0) is unavailable, so §4(d)(1) applies: we ship the complete
corresponding source of those libraries _and_ the build recipe, with every pinned commit and
CMake flag, so the helper can be rebuilt from a modified library. `scripts/native/build-heif.ps1`
is that recipe; `SOURCES.md` walks through it.

> A separate process is **not** an LGPL exemption, and neither is a feature flag. The recipe
> is what discharges the obligation.

### 3. GPL components

| Component                                     | Where                                            | Effect                                                                |
| --------------------------------------------- | ------------------------------------------------ | --------------------------------------------------------------------- |
| x265 4.1 (GPL-2.0-or-later)                   | statically inside `heif-enc.exe`                 | makes that executable a GPL work; its source ships in `upstream/x265` |
| libimagequant 2.4.1 (GPL-3.0-or-later option) | inside `libimagequant.dll` in the libvips bundle | makes the shipped libvips DLL set GPL-3.0-or-later as a whole         |
| FFTW 3.3.11 (GPL-2.0-or-later)                | `libfftw3-3.dll`                                 | same                                                                  |
| Poppler 26.08.0 (GPL-2.0-or-later)            | `libpoppler-*.dll`                               | unused by the product, but present, so its source is owed too         |
| `imagequant` 4.4.1 crate (GPL-3.0-or-later)   | statically inside `do-worker.exe`                | consistent with the application licence                               |

Consequence worth stating explicitly: **you may not describe the shipped libvips binaries as
"LGPL only"**. See ADR 0006 §2.

> **Open question on the libimagequant row.** Upstream build-win64-mxe states that the bundle
> links a fork of the **BSD-2-Clause** libimagequant 2.4.1, not libimagequant under its GPL
> option, and the source of the lovell/libimagequant 2.4.1 tag carries a BSD-2-Clause `COPYRIGHT`.
> If that is right, this row and ADR 0006 §2 overstate the obligation. The current description is
> the cautious one: Poppler and FFTW make the DLL set GPL anyway, and its source ships either way.

## Attribution you must not drop

- **FreeType** — the FreeType Licence requires the product documentation to credit FreeType.
  `docs/user/licensing.md` carries the credit; keep it there.
- **zlib, libpng, libtiff, IJG (MozJPEG/libjpeg-turbo)** — their notices must travel with the
  binaries. They do: `native/dist/licenses/` is bundled into the installer and mirrored under
  `third_party/licenses/`.

## Patents are a separate question

No licence in this product grants rights to any patent essential to HEVC. Accepting the GPL
does not make HEIC encoding royalty-free. See [`docs/user/heic.md`](../user/heic.md). AV1
(libaom, dav1d) and WebP do carry explicit patent grants, reproduced under
`third_party/licenses/aom/PATENTS` and `third_party/licenses/libwebp/PATENTS`; those are
grants, not restrictions, and are GPL-3-compatible.

## Keeping the audit honest

| Change you make                                         | What you must re-run                                                                                    |
| ------------------------------------------------------- | ------------------------------------------------------------------------------------------------------- |
| add/bump a Rust crate                                   | `cargo deny check licenses` and `pwsh scripts/licenses/gen-notices.ps1`                                 |
| add/bump an npm package                                 | `pwsh scripts/licenses/gen-notices.ps1` (it re-derives the JS graph and enforces its own allow-list)    |
| bump a native pin in `third_party/native-manifest.json` | update `third_party/license-sources.json`, then `fetch-license-texts.ps1 -Strict` and `gen-notices.ps1` |
| change a build flag that enables a new codec            | update `license-sources.json` **and** §2.4 of the notices — an enabled plugin is a new component        |

CI enforces this: `gen-notices.ps1 -Check` fails the build when the committed notices no
longer match the graphs, and `fetch-license-texts.ps1 -Strict` fails when any component lacks
a licence text.

## Rejected on licence grounds

- **zenjpeg** — AGPL-3.0-only OR commercial. The AGPL network clause is inappropriate for an
  offline desktop application and is not what the project accepted. `deny.toml` blocks every
  AGPL identifier.
- **Adobe ICC profiles** — no redistribution right.
- **The `libvips` Rust crate** — rejected for a technical reason (does not build on MSVC,
  ADR 0001), not a licence one, but `deny.toml` bans it so it cannot reappear transitively.

## macOS and Linux

They do not use the Windows bundle. `scripts/fetch-native.sh` compiles a smaller set, listed in §2.5
of the notices: no Poppler, FFTW, cairo, Pango, librsvg, LibRaw or OpenSlide. libheif, libexif and the
other libraries are linked statically into libvips there, so replacing one means rebuilding with that
script, from the sources in the archive.
