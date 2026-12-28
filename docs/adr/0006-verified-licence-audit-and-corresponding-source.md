# ADR 0006 — Verified licence audit, and the concrete corresponding-source arrangement

**Status:** accepted (2026-09-08). Supersedes the licence _estimates_ in ADR 0002 with an
audit of the components actually present in the built tree. ADR 0002 remains the record of
_why_ each engine was chosen; this ADR records what the audit found and what changed as a
result.

## Context

ADR 0002 was written before the native helpers existed. It reasoned about upstream projects.
This ADR is written after `native/dist` actually contains 61 DLLs, 16 executables and two
helper sets we built ourselves, so the question is no longer "what would libvips oblige us to
do" but "what is in the file we are about to ship".

Three dependency graphs exist and no single tool sees more than one of them:

| Graph  | Tool                          | Coverage                                                 |
| ------ | ----------------------------- | -------------------------------------------------------- |
| Cargo  | `cargo deny`, `cargo about`   | complete, automated                                      |
| pnpm   | `pnpm ls` + the virtual store | complete, automated (`scripts/licenses/gen-notices.ps1`) |
| native | **none**                      | hand audit: `third_party/license-sources.json`           |

The third graph is the one with the copyleft in it, and it is the one no tool covers. It is
therefore maintained as a reviewed data file, 56 components, each with the SPDX expression we
distribute under, the linking mode, the exact files it is inside, and a committed licence text.

## Decisions

### 1. The native licence audit is a first-class, checked artefact

`third_party/license-sources.json` is the audit. `scripts/licenses/fetch-license-texts.ps1`
populates `third_party/licenses/<component>/` from the pinned upstream ref (or from the copy
extracted out of the very archive that produced the binary, which is better evidence) and
records the SHA-256 of each retrieved text. `scripts/licenses/gen-notices.ps1` generates
`third_party/THIRD-PARTY-NOTICES.md` from all three graphs; CI runs it with `-Check` so a
dependency bump cannot land with stale notices.

### 2. Finding: the shipped libvips DLL set is GPL-3.0-or-later, not LGPL-2.1-or-later

ADR 0002 recorded libvips as "LGPL-2.1-or-later; bundle includes GPL-compatible deps". The
audit of `native/win-x64/licenses/libvips-bundle-versions.json` shows the `build-win64-mxe`
"all" bundle contains:

- **libimagequant 2.4.1** — dual GPL-3.0-or-later / commercial; we take the GPL option
- **FFTW 3.3.11** — GPL-2.0-or-later
- **Poppler 26.08.0** — GPL-2.0-or-later (unused by this product but present in the payload)

so the combination in `native/dist` is **effectively GPL-3.0-or-later as a whole**. This does
not block anything — the application is GPL-3.0-or-later — but it changes what may be _said_
about the binaries and it means the corresponding-source obligation extends to Poppler and
FFTW even though the product never calls them. This is recorded in THIRD-PARTY-NOTICES.md §1.2
and is a named risk if a future release wants to drop to LGPL-only bundling (it would require
the `web` rather than the `all` libvips variant, losing magickload, OpenSlide and RAW).

### 3. Findings: licence _choices_ that must be stated, not assumed

Six shipped components are dual-licensed, and only one option in each pair is GPL-3
compatible. The choice is now recorded per component and reproduced in the notices:

| Component                   | Options                        | We take              | Why the other option fails                                                                                                                                                        |
| --------------------------- | ------------------------------ | -------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| cairo 1.18.4                | LGPL-2.1-only OR MPL-1.1       | **LGPL-2.1-only**    | MPL-1.1 is GPL-incompatible. LGPL 2.1 §3 permits conversion to GPL-2.0-or-later, hence to GPL-3.0.                                                                                |
| LibRaw 0.22.2               | LGPL-2.1-only OR CDDL-1.0      | **LGPL-2.1-only**    | CDDL-1.0 is GPL-incompatible.                                                                                                                                                     |
| Zstandard 1.5.7             | BSD-3-Clause OR GPL-2.0-only   | **BSD-3-Clause**     | GPL-2.0-**only** cannot be combined with GPL-3.0.                                                                                                                                 |
| FreeType 2.14.3             | FTL OR GPL-2.0-or-later        | **FTL**              | FTL is GPL-3-compatible (it is _not_ GPL-2-compatible, which is why upstream dual-licenses). The FTL requires a credit in the documentation; `docs/user/licensing.md` carries it. |
| libimagequant 2.4.1 / 4.4.1 | GPL-3.0-or-later OR commercial | **GPL-3.0-or-later** | The brief requires the GPL option; no commercial licence is needed or claimed.                                                                                                    |
| Highway 1.4.0               | Apache-2.0 OR BSD-3-Clause     | either               | Both are compatible; no choice is forced.                                                                                                                                         |

### 4. x265 is compatible; the HEVC patent question is separate and stays separate

x265 4.1 is **GPL-2.0-or-later**. The "or later" clause permits use under GPL-3.0, so
`heif-enc.exe` — which statically links x265 (GPL-2+), libheif (LGPL-3+), libde265 (LGPL-3+),
libjpeg-turbo, libpng, libtiff and zlib — is distributable as a GPL work whose corresponding
source we ship. Note that libheif's own `COPYING` places the _sample applications_ (which
`heif-enc`/`heif-dec`/`heif-info` are) under MIT while the library is LGPL; that does not
change the analysis, because the linked result is governed by the strongest terms present,
which is x265's GPL.

**HEVC patents are not addressed by any of this.** No licence in the chain grants patent
rights to the HEVC standard, and GPL acceptance does not create them. This is documented for
users in `docs/user/heic.md`, separately from copyright licensing, and the capability
registry does not treat "compiled in" as "royalty-free to use".

### 5. HEIC and Jpegli are no longer gated

ADR 0002 gated both on "the helper builds and passes round-trip tests on this machine". Both
constraints are resolved, on this machine, with recorded evidence:

- `heif-enc --list-encoders` → `x265 = x265 HEVC encoder (4.1) [default]`;
  `heif-dec --list-decoders` → `libde265 HEVC decoder, version 1.1.2`; round trips at
  q50/4:2:0, lossless/4:4:4 (byte-identical PNG back) and 10-bit/4:2:0 recorded in
  `target/native-logs/heif-verify.json`.
- `cjpegli`/`djpegli` built and round-tripped (`target/native-logs/jpegli-verify.json`).

Both helper sets are `/MT` static builds whose only import is `kernel32.dll`
(`dumpbin /dependents`), so they carry no DLL of their own into the installer.

The remaining gates are named in `docs/dev/STATUS.md`; "no macOS artifact exists" is one of
them, and it is a platform gate, not a licence gate.

### 6. The corresponding-source arrangement is a build step, not a promise

`scripts/release/package-corresponding-source.ps1` produces a single archive containing the
application source at the released commit, every patch we apply, the build scripts with their
exact flags, the pins (`Cargo.lock`, `pnpm-lock.yaml`, both native manifests), all licence
texts, and — for every copyleft component we build ourselves — the upstream source cloned at
the exact commit **with our patch already applied**, so the tree in the archive is the tree
that was compiled. Verified run on 2026-09-08: 80.3 MB, embedding x265 4.1 (patched),
libde265 1.1.2 and libheif 1.23.4.

For statically-linked LGPL code (libheif, libde265 inside the three helper executables) the
LGPL-3.0 §4(d)(1) obligation is met by shipping that source plus the pinned build recipe, so
a recipient can rebuild the helper from a modified library and drop it into the installation's
`native/` folder. For LGPL DLLs the §4(d)(0) route applies: the file can simply be replaced.
A separate process is _not_ claimed as an exemption anywhere.

### 7. `deny.toml` is an explicit allow-list, migrated to cargo-deny 0.20

Two defects were found and fixed while making the check actually run:

- `Zlib-acknowledgement` is not a valid SPDX identifier (the identifier is
  `zlib-acknowledgement`, lower-case) and made the config fail to parse;
- `highlight = "all-duplicates"` is not a valid value (`all` is);
- cargo-deny 0.20 removed `[licenses] deny`, so the rejected identifiers now live in a
  reviewed comment block and the allow-list is the entire policy: anything not listed fails.

`cargo deny check licenses` now passes (`licenses ok`), with warnings only for allow-list
entries that the current graph does not exercise.

## Consequences

- A dependency bump that introduces a new licence fails CI in three places: `cargo deny`
  (Cargo), the allow-list in `gen-notices.ps1` (JS), and `gen-notices.ps1 -Check` (native, via
  a stale notices file).
- Dropping the GPL components is not possible without changing the product: libimagequant is
  the required palette quantizer per the brief, and x265 is the only HEVC encoder we ship.
  The product is GPL-3.0-or-later by construction, not by preference.
- Anyone distributing binaries must run `package-corresponding-source.ps1` and publish its
  output alongside them. `docs/dev/licensing.md` is the checklist.
- **Updated 2026-12-28:** macOS and Linux now compile their own component set, listed in
  §2.5 of the notices, and the source archive also carries the Windows bundle's sources.
- (Original text) A macOS release cannot reuse this audit: a Homebrew-fed macOS libvips has a different
  component set, so §2 above must be re-derived before a DMG is published. This is stated in
  `scripts/fetch-native.sh` and in the manifest's `macos_universal` block.
