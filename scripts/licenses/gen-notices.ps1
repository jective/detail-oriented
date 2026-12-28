<#
.SYNOPSIS
  Generate third_party/THIRD-PARTY-NOTICES.md from the three real dependency graphs.

.DESCRIPTION
  DetailOriented Pro has three independent dependency graphs and no single tool sees all of
  them, so this script stitches them together:

    1. NATIVE   third_party/license-sources.json - the hand-reviewed audit of every native
                component that ends up inside native/dist or inside a helper executable,
                cross-checked against third_party/native-manifest.json and
                native/win-x64/licenses/libvips-bundle-versions.json.
                Licence texts live in third_party/licenses/<id>/ (scripts/licenses/
                fetch-license-texts.ps1 puts them there).
    2. RUST     `cargo about generate` over the real Cargo.lock for the three shipped targets.
    3. JS       the pnpm virtual store, split into "ships inside the app" (the production
                closure, which vite bundles into dist/) and "build-time only".

  The output is deterministic apart from the generation timestamp, so `git diff` on it is a
  meaningful review of a dependency bump.

.PARAMETER SkipCargoAbout
  Reuse the previously generated Cargo section instead of re-running cargo-about (which needs
  the network the first time it caches a licence text). Fails if there is nothing to reuse.

.PARAMETER Check
  Do not write; exit non-zero if the generated content differs from the committed file. This
  is what CI runs so a dependency change cannot land without regenerating the notices.
#>
[CmdletBinding()]
param(
    [switch]$SkipCargoAbout,
    [switch]$Check
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$Out = Join-Path $Root 'third_party/THIRD-PARTY-NOTICES.md'
$CargoSection = Join-Path $Root 'target/notices-cargo.md'
$SourcesPath = Join-Path $Root 'third_party/license-sources.json'
$NativeManifest = Join-Path $Root 'third_party/native-manifest.json'
$sb = New-Object System.Text.StringBuilder
function W([string]$s = '') { [void]$sb.AppendLine($s) }

$sources = Get-Content $SourcesPath -Raw | ConvertFrom-Json
$native = Get-Content $NativeManifest -Raw | ConvertFrom-Json

# ---------------------------------------------------------------- 0. header

W '# Third-party notices — DetailOriented Pro'
W ''
W '**This file is generated. Do not edit it by hand.**'
W 'Run `pwsh scripts/licenses/gen-notices.ps1` after any dependency change; CI runs'
W '`gen-notices.ps1 -Check` and fails if the committed file is stale.'
W ''
W ("Generated: {0}" -f (Get-Date -Format 'yyyy-MM-dd'))
W ''
W 'DetailOriented Pro is licensed **GPL-3.0-or-later** (`LICENSE`). This file lists every'
W 'third-party work distributed with it, the licence under which it is distributed, how it is'
W 'linked, and — where the licence requires it — what a distributor must additionally supply.'
W ''
W 'Sources of truth:'
W ''
W '| Graph | Enumerated from | Policy gate |'
W '|---|---|---|'
W '| Native libraries and helper executables | `third_party/license-sources.json`, `third_party/native-manifest.json`, `native/win-x64/licenses/libvips-bundle-versions.json` | hand review (no tool can see these) |'
W '| Rust crates | `Cargo.lock` via `cargo about` | `cargo deny check licenses` |'
W '| JavaScript packages | the pnpm virtual store (`node_modules/.pnpm`), with the production closure walked from `package.json` | this script (allow-list below) |'
W ''
W 'Licence texts referenced below are committed verbatim under `third_party/licenses/<component>/`.'
W ''

# ---------------------------------------------------------------- 1. obligations

W '## 1. Obligations a distributor must meet'
W ''
W 'Read this section before redistributing a build.'
W ''
W '### 1.1 The application itself (GPL-3.0-or-later)'
W ''
W 'Anyone distributing a DetailOriented Pro binary must offer the complete corresponding source'
W 'for it. `pwsh scripts/release/package-corresponding-source.ps1` produces exactly that archive'
W '(application source, pinned dependency manifests, every patch we apply, and the native build'
W 'scripts). `docs/dev/licensing.md` describes what to ship and where.'
W ''
W '### 1.2 The Windows libvips DLL set is GPL-3.0-or-later as a whole'
W ''
W 'This section is about Windows. The macOS and Linux libvips is compiled by'
W '`scripts/fetch-native.sh` without FFTW, Poppler or any other GPL component (section 2.5).'
W ''
W 'libvips'' own code is LGPL-2.1-or-later, but the prebuilt `build-win64-mxe` "all" bundle we'
W 'ship links **libimagequant 2.4.1** (used under its GPL-3.0-or-later option) and **FFTW 3.3.11**'
W '(GPL-2.0-or-later), and the bundle also contains **Poppler** (GPL-2.0-or-later). The'
W 'combination distributed in `native/dist` is therefore effectively **GPL-3.0-or-later**, not'
W 'LGPL. That is compatible with this application and is one reason the product is GPL-3.0-or-later'
W 'rather than permissively licensed, but a distributor must not describe the shipped libvips'
W 'binaries as "LGPL only".'
W ''
W '### 1.3 LGPL components (relinking)'
W ''
W 'The LGPL requires that a recipient be able to modify the LGPL part and relink. How that is'
W 'satisfied depends on how each component is linked:'
W ''
W '| Component | Licence | How it is linked | How the obligation is met |'
W '|---|---|---|---|'
$lgpl = @($sources.components | Where-Object { $_.copyleft -eq 'lgpl' })
foreach ($c in $lgpl) {
    $how = switch ($c.linking) {
        'static-in-helper' { 'statically linked into a helper `.exe` we build' }
        'dynamic' { 'separate DLL, loaded at runtime; replaceable in place' }
        'dynamic-in-bundle' { 'separate DLL inside the libvips bundle; replaceable in place' }
        default { $c.linking }
    }
    $met = if ($c.linking -eq 'static-in-helper') {
        'complete corresponding source **and** the pinned build recipe (`scripts/native/build-heif.ps1`, exact commits and CMake flags) so the helper can be rebuilt and relinked from a modified library — LGPL-3.0 §4(d)(1)'
    } else {
        'the DLL can be replaced with a user-built one without touching the application (LGPL-2.1 §6(b) / LGPL-3.0 §4(d)(0)); corresponding source and the fetch recipe are shipped'
    }
    W ("| {0} {1} | {2} | {3} | {4} |" -f $c.project, $c.version, $c.spdx, $how, $met)
}
W ''
W '> A separate process or a feature flag is **not** by itself an LGPL exemption. The concrete'
W '> arrangement above (replaceable DLLs, plus source and a reproducible relink recipe for the'
W '> statically-linked helpers) is what satisfies the licence.'
W ''
W 'On macOS and Linux, libexif and libheif are linked statically into libvips. The same rule'
W 'applies as for the helpers: their source and `scripts/fetch-native.sh` ship with the release,'
W 'so `libvips` can be rebuilt from a modified copy and replaced in the `native` folder.'
W ''
W '### 1.4 GPL components other than the application'
W ''
W '| Component | Licence | Where it is | Consequence |'
W '|---|---|---|---|'
foreach ($c in @($sources.components | Where-Object { $_.copyleft -eq 'gpl' })) {
    $cons = switch ($c.id) {
        'x265' { 'makes `heif-enc.exe` a GPL work as distributed; its corresponding source ships with the release' }
        'libimagequant' { 'makes the shipped libvips DLL set GPL-3.0-or-later (see 1.2)' }
        'fftw' { 'GPL-2.0-or-later; combines with GPL-3.0 under the "or later" clause' }
        'poppler' { 'GPL-2.0-or-later; unused by the product but present in the bundle, so its source must be offered too' }
        default { 'corresponding source must be offered' }
    }
    W ("| {0} {1} | {2} | {3} | {4} |" -f $c.project, $c.version, $c.spdx, ($c.ships_as -join ', '), $cons)
}
W ''
W '### 1.5 Patent grants and patent risk (not copyright licences)'
W ''
W '- **HEVC / H.265** (`heif-enc.exe`, x265): the HEVC standard is covered by patents pooled by'
W '  MPEG LA / Access Advance / Velos Media and by unpooled holders. x265''s GPL-2.0-or-later'
W '  licence grants **no** patent rights, and neither does this application. Accepting the GPL'
W '  does not make HEIC *encoding* royalty-free anywhere. See `docs/user/heic.md`.'
W '- **AV1** (libaom, dav1d): the Alliance for Open Media Patent License 1.0 ships alongside the'
W '  BSD-2-Clause grant (`third_party/licenses/aom/PATENTS`). It is a grant that terminates on'
W '  patent litigation, not a redistribution restriction, and is GPL-3.0-compatible.'
W '- **WebP** (libwebp): carries an Additional IP Rights Grant (`third_party/licenses/libwebp/PATENTS`).'
W '- **Jpegli** (`third_party/licenses/jpegli/PATENTS`): Google''s additional patent grant.'
W ''
W '### 1.6 Attribution required by name'
W ''
W '- **FreeType**: the FreeType Licence requires that the product documentation credit FreeType.'
W '  `docs/user/licensing.md` carries that credit.'
W '- **zlib / libpng / libtiff / IJG**: their notices must not be removed from the distribution;'
W '  they are reproduced verbatim under `third_party/licenses/` and shipped in `native/dist/licenses/`.'
W ''

# ---------------------------------------------------------------- 2. native components

W '## 2. Native components (redistributed binaries)'
W ''
W 'Every row is a component whose compiled code is inside the installer payload. `Linked as`'
W 'says how it is integrated; `Choice` records which option we take where upstream offers more'
W 'than one, because that choice is what makes the combination legal.'
W ''
W '| Component | Version | SPDX (as distributed) | Linked as | In file(s) | Licence text |'
W '|---|---|---|---|---|---|'
foreach ($c in $sources.components) {
    $texts = @($c.license_files | ForEach-Object { "[``$_``](licenses/$($c.id)/$_)" }) -join ', '
    W ("| {0} | {1} | `{2}` | {3} | {4} | {5} |" -f `
            $c.project, $c.version, $c.spdx, $c.linking, (($c.ships_as -join ', ')), $texts)
}
W ''
W '### 2.1 Where an upstream licence choice was made'
W ''
foreach ($c in @($sources.components | Where-Object { $_.PSObject.Properties.Name -contains 'spdx_choice' -and $_.spdx_choice })) {
    W ("- **{0}** — {1}" -f $c.project, $c.spdx_choice)
}
W ''
W '### 2.2 Components we build from source, and the patches we apply'
W ''
W 'Modifying a component triggers extra obligations (marking the modification, shipping the'
W 'modified source). These are the only components we modify, and the patches are committed'
W 'under `third_party/patches/`.'
W ''
W '| Component | Ref / commit | Patch | Why |'
W '|---|---|---|---|'
foreach ($b in $native.built_from_source) {
    if (-not $b.patches -or @($b.patches).Count -eq 0) {
        W ("| {0} | ``{1}`` (`{2}`) | none | — |" -f $b.project, $b.ref, $b.commit.Substring(0, 12))
        continue
    }
    foreach ($p in $b.patches) {
        # first sentence: a period followed by a space (so "x265 4.1" is not cut in half)
        $why = if ($p.reason -match '^(.+?\.)(\s|$)') { $Matches[1] } else { $p.reason }
        W ("| {0} | ``{1}`` (`{2}`) | [``{3}``]({4}) | {5} |" -f `
                $b.project, $b.ref, $b.commit.Substring(0, 12), (Split-Path -Leaf $p.file), ($p.file -replace '^third_party/', ''), $why)
    }
}
W ''
W '### 2.3 Prebuilt archives we redistribute unmodified'
W ''
W '| Archive | Version | SHA-256 | Source |'
W '|---|---|---|---|'
foreach ($w in $native.windows_x64) {
    W ("| ``{0}`` | {1} | ``{2}`` | {3} |" -f $w.file, $w.version, $w.sha256, $w.source)
}
W ''
W '### 2.4 Enabled codec plugins in the components we build'
W ''
W 'The HEIC helper (`heif-enc.exe` / `heif-dec.exe` / `heif-info.exe`) is configured by'
W '`scripts/native/build-heif.ps1` with exactly these codecs compiled in — everything else'
W '(aom, dav1d, rav1e, SVT-AV1, kvazaar, x264, uvg266, vvenc/vvdec, OpenH264, FFmpeg, OpenJPEG,'
W 'OpenJPH, uncompressed) is explicitly **off**, and dynamic plugin loading is disabled'
W '(`ENABLE_PLUGIN_LOADING=OFF`), so the helper cannot pick up a codec from the host machine:'
W ''
W '| Role | Plugin | Provided by | Licence |'
W '|---|---|---|---|'
W '| HEIC encode | `x265` | x265 4.1 (X265_BUILD 215), 8/10/12-bit multilib | GPL-2.0-or-later |'
W '| HEIC decode | `libde265` | libde265 1.1.2 | LGPL-3.0-or-later |'
W '| JPEG in/out | `jpeg` | libjpeg-turbo 3.2.0 | IJG AND BSD-3-Clause AND Zlib |'
W '| PNG in/out | (built in) | libpng 1.6.58 + zlib 1.3.2 | libpng-2.0, Zlib |'
W '| TIFF in | (built in) | libtiff 4.7.2 | libtiff |'
W ''
W 'AVIF is deliberately **not** produced by the HEIC helper: it comes from the pinned libavif'
W 'tools (`avifenc`/`avifdec`, aom encoder + dav1d decoder), so there is exactly one AV1 stack.'
W ''

W '### 2.5 macOS and Linux'
W ''
W 'Section 2''s table lists what the Windows installer contains. The macOS and Linux packages'
W 'contain only the components below, each compiled by `scripts/fetch-native.sh` from the pinned'
W 'source in `third_party/native-manifest.json`. Their licence texts, copied from those sources,'
W 'are inside every package under `native/licenses/`.'
W ''
W '| Component | Version | Licence | Platforms |'
W '|---|---|---|---|'
$macOnly = @('glib', 'libffi', 'pcre2', 'proxy-libintl')
foreach ($u in $native.unix.from_source) {
    W ("| {0} | {1} | ``{2}`` | {3} |" -f $u.id, $u.version, $u.license, $(if ($macOnly -contains $u.id) { 'macOS' } else { 'macOS, Linux' }))
}
foreach ($id in 'jpegli', 'x265', 'libde265', 'libheif') {
    $b = $native.built_from_source | Where-Object { $_.id -eq $id }
    W ("| {0} | {1} | ``{2}`` | macOS, Linux |" -f $b.id, $b.ref, $b.license)
}
W '| skcms | the libjxl 0.12.0 submodule | `BSD-3-Clause` | macOS, Linux |'
W '| libyuv | the commit pinned by libavif 1.4.2 | `BSD-3-Clause` | macOS, Linux |'
W ''
W 'libheif appears twice: an AV1-only build inside libvips, and the HEVC build (with x265 and'
W 'libde265) inside `heif-enc`, `heif-dec` and `heif-info`, which makes those three GPL works.'
W 'The Linux package uses the system copies of GTK, WebKitGTK and GLib and ships none of them.'
W ''

# ---------------------------------------------------------------- 3. rust

W '## 3. Rust crates'
W ''
W 'Enumerated by `cargo about generate --config third_party/about.toml third_party/about.hbs`'
W 'over `Cargo.lock` for `x86_64-pc-windows-msvc`, `aarch64-apple-darwin`, `x86_64-apple-darwin` and'
W '`x86_64-unknown-linux-gnu`. Development-only dependencies are excluded; build dependencies are'
W 'included because their terms attach to the corresponding source we distribute.'
W ''
W '`cargo deny check licenses` enforces the same allow-list from `deny.toml`.'
W ''

if (-not $SkipCargoAbout) {
    Write-Host 'running cargo about…' -ForegroundColor Cyan
    New-Item -ItemType Directory -Force (Split-Path -Parent $CargoSection) | Out-Null
    & cargo about generate --config (Join-Path $Root 'third_party/about.toml') `
    (Join-Path $Root 'third_party/about.hbs') -o $CargoSection
    if ($LASTEXITCODE -ne 0) { throw 'cargo about failed' }
}
if (-not (Test-Path $CargoSection)) {
    throw "no cargo section at $CargoSection - run without -SkipCargoAbout (needs `cargo install cargo-about --locked --features cli`)"
}
W ((Get-Content $CargoSection -Raw) -replace "`r`n", "`n").TrimEnd()
W ''

# ---------------------------------------------------------------- 4. javascript

W '## 4. JavaScript packages'
W ''

# Full set (production + build-time) from the pnpm virtual store.
$store = Join-Path $Root 'node_modules/.pnpm'
if (-not (Test-Path $store)) { throw "missing $store - run `pnpm install` first" }
$pkgs = @{}
foreach ($d in Get-ChildItem $store -Directory) {
    $nm = Join-Path $d.FullName 'node_modules'
    if (-not (Test-Path $nm)) { continue }
    foreach ($e in Get-ChildItem $nm -Directory) {
        $cands = if ($e.Name.StartsWith('@')) { Get-ChildItem $e.FullName -Directory } else { @($e) }
        foreach ($c in $cands) {
            $pj = Join-Path $c.FullName 'package.json'
            if (-not (Test-Path $pj)) { continue }
            try { $j = Get-Content $pj -Raw | ConvertFrom-Json } catch { continue }
            if (-not $j.name -or -not $j.version) { continue }
            # Prebuilt per-platform binaries of build tools (esbuild, rollup, ...). pnpm installs
            # only the host's, so listing them would make this file depend on who generated it.
            if ($j.PSObject.Properties.Name -contains 'os' -or $j.PSObject.Properties.Name -contains 'cpu') { continue }
            $lic = $null
            if ($j.PSObject.Properties.Name -contains 'license') {
                $lic = if ($j.license -is [string]) { $j.license } else { $j.license.type }
            }
            if (-not $lic -and ($j.PSObject.Properties.Name -contains 'licenses')) {
                $lic = (@($j.licenses) | ForEach-Object { $_.type }) -join ' OR '
            }
            if (-not $lic) { $lic = 'UNDECLARED' }
            # A PSCustomObject, not an [ordered] hashtable: Sort-Object cannot see the
            # properties of a dictionary, so an ordered hashtable here silently produced an
            # UNSORTED (and therefore run-to-run unstable) package list.
            $pkgs["$($j.name)@$($j.version)"] = [pscustomobject]@{
                name = $j.name; version = $j.version; license = $lic; path = $c.FullName
            }
        }
    }
}

# Production closure = what vite bundles into dist/ and therefore what ships in the installer.
#
# This is computed by walking `dependencies` (and `optionalDependencies`) outward from the
# root package.json's `dependencies`, over the packages found in the store above. It is NOT
# computed from `pnpm ls --prod --json`, which was observed on 2026-09-08 to classify the same
# graph differently between consecutive invocations - and a notices file that changes without
# the dependencies changing makes the `-Check` gate worthless.
#
# The walk resolves a dependency by NAME and includes every version of that name present in
# the store, because PowerShell has no semver range resolver. That is deliberately
# CONSERVATIVE: it can mark a package as "shipped" that is in fact only used at build time,
# never the reverse. Over-listing a package in the notices is harmless; under-listing is not.
Write-Host 'computing the production closure…' -ForegroundColor Cyan
$byName = @{}
foreach ($p in $pkgs.Values) {
    if (-not $byName.ContainsKey($p.name)) { $byName[$p.name] = @() }
    $byName[$p.name] += $p
}
$prodIds = New-Object 'System.Collections.Generic.HashSet[string]'
$rootPkg = Get-Content (Join-Path $Root 'package.json') -Raw | ConvertFrom-Json
$frontier = New-Object System.Collections.Generic.Queue[string]
foreach ($n in $rootPkg.dependencies.PSObject.Properties.Name) { $frontier.Enqueue($n) }
$seenNames = New-Object 'System.Collections.Generic.HashSet[string]'
while ($frontier.Count -gt 0) {
    $n = $frontier.Dequeue()
    if (-not $seenNames.Add($n)) { continue }
    if (-not $byName.ContainsKey($n)) { continue }
    foreach ($p in $byName[$n]) {
        [void]$prodIds.Add("$($p.name)@$($p.version)")
        try { $j = Get-Content (Join-Path $p.path 'package.json') -Raw | ConvertFrom-Json } catch { continue }
        foreach ($field in @('dependencies', 'optionalDependencies')) {
            if ($j.PSObject.Properties.Name -notcontains $field -or -not $j.$field) { continue }
            foreach ($dep in $j.$field.PSObject.Properties.Name) { $frontier.Enqueue($dep) }
        }
    }
}

# Licence policy for the JS graph. Mirrors deny.toml's intent; anything outside it is an error.
$jsAllowed = @(
    'MIT', 'MIT-0', '0BSD', 'ISC', 'Apache-2.0', 'BSD-2-Clause', 'BSD-3-Clause', 'BlueOak-1.0.0',
    'CC0-1.0', 'CC-BY-4.0', 'Unlicense', 'Zlib', 'Python-2.0', 'MPL-2.0',
    'Apache-2.0 OR MIT', 'MIT OR Apache-2.0', '(MIT OR Apache-2.0)', '(MIT OR CC0-1.0)',
    # SIL Open Font License 1.1: bundled font files (@fontsource-variable/newsreader). Fonts are
    # distributed alongside, not compiled into, the GPL program; OFL permits bundling and
    # redistribution with software and requires the licence text to accompany the font (it does,
    # under third_party/licenses/ and in the generated notices). Reserved Font Name honoured.
    'OFL-1.1'
)
$violations = @($pkgs.Values | Where-Object { $jsAllowed -notcontains $_.license })
if ($violations.Count -gt 0) {
    Write-Warning ("JS packages with a licence outside the reviewed allow-list:`n" +
        (($violations | ForEach-Object { "  $($_.name)@$($_.version): $($_.license)" }) -join "`n"))
}

$prod = @($pkgs.Values | Where-Object { $prodIds.Contains("$($_.name)@$($_.version)") } | Sort-Object -Property name, version)
$dev = @($pkgs.Values | Where-Object { -not $prodIds.Contains("$($_.name)@$($_.version)") } | Sort-Object -Property name, version)

W ("The frontend is bundled by Vite, so only the **production** closure ({0} packages) has code" -f $prod.Count)
W ("inside the installer. The remaining {0} packages are build-time only (TypeScript, ESLint," -f $dev.Count)
W 'Vite, Vitest, Prettier, the Tauri CLI and their transitive dependencies); they are listed'
W 'because their terms attach to the corresponding source we distribute, not because their code'
W 'ships. The per-platform binary packages of those build tools are omitted: which ones are'
W 'installed depends on the host, and they carry the licence of the tool they belong to.'
W ''
W '### 4.1 Licence totals'
W ''
W '| Licence | Shipped (production) | Build-time only |'
W '|---|---|---|'
$allLic = @($pkgs.Values | ForEach-Object { $_.license } | Sort-Object -Unique)
foreach ($l in $allLic) {
    $p = @($prod | Where-Object { $_.license -eq $l }).Count
    $d = @($dev | Where-Object { $_.license -eq $l }).Count
    W ("| ``{0}`` | {1} | {2} |" -f $l, $p, $d)
}
W ''
W 'Every identifier above is permissive or weak-copyleft and therefore combinable with a'
W 'GPL-3.0-or-later work. No GPL-incompatible identifier (CDDL, EPL, MS-PL, SSPL, BUSL,'
W 'Elastic, non-commercial Creative Commons) appears in either column.'
W ''
W '### 4.2 Packages whose code ships inside the application'
W ''
W '| Package | Version | Licence |'
W '|---|---|---|'
foreach ($p in $prod) { W ("| ``{0}`` | {1} | ``{2}`` |" -f $p.name, $p.version, $p.license) }
W ''
W '### 4.3 Build-time-only packages'
W ''
W '<details><summary>{0} packages</summary>'.Replace('{0}', "$($dev.Count)")
W ''
W '| Package | Version | Licence |'
W '|---|---|---|'
foreach ($p in $dev) { W ("| ``{0}`` | {1} | ``{2}`` |" -f $p.name, $p.version, $p.license) }
W ''
W '</details>'
W ''

# ---------------------------------------------------------------- 5. build-time toolchain

W '## 5. Build-time-only native toolchain'
W ''
W 'These are not redistributed with the product and create no notice obligation; they are listed'
W 'so a native helper build is reproducible (`third_party/tools-manifest.json`).'
W ''
W '| Tool | Version | Licence | Used for |'
W '|---|---|---|---|'
$tools = Get-Content (Join-Path $Root 'third_party/tools-manifest.json') -Raw | ConvertFrom-Json
foreach ($t in $tools.tools) {
    $used = if ($t.PSObject.Properties.Name -contains 'needed_by') { ($t.needed_by -join ', ') }
    elseif ($t.required) { 'all native helper builds' } else { 'optional fallback compiler' }
    W ("| {0} | {1} | ``{2}`` | {3} |" -f $t.project, $t.version, $t.license, $used)
}
W ''
W '---'
W ''
W 'Questions about these terms, or a request for corresponding source, should go through the'
W 'project''s issue tracker. See `docs/dev/licensing.md` for the distributor checklist and'
W '`docs/user/licensing.md` for the end-user summary.'

$text = $sb.ToString() -replace "`r`n", "`n"

if ($Check) {
    if (-not (Test-Path $Out)) { throw "$Out does not exist; run gen-notices.ps1 without -Check" }
    $have = ((Get-Content $Out -Raw) -replace "`r`n", "`n")
    # The generation date is the only volatile line.
    $strip = { param($s) ($s -split "`n" | Where-Object { $_ -notmatch '^Generated: ' }) -join "`n" }
    if ((& $strip $have) -ne (& $strip $text)) {
        # Write what we generated so the difference can be inspected rather than guessed at.
        $dbg = Join-Path $Root 'target/notices-expected.md'
        New-Item -ItemType Directory -Force (Split-Path -Parent $dbg) | Out-Null
        [System.IO.File]::WriteAllText($dbg, $text, (New-Object System.Text.UTF8Encoding($false)))
        throw "third_party/THIRD-PARTY-NOTICES.md is stale. Expected content written to target/notices-expected.md; run: pwsh scripts/licenses/gen-notices.ps1"
    }
    Write-Host 'THIRD-PARTY-NOTICES.md is up to date.' -ForegroundColor Green
    exit 0
}

[System.IO.File]::WriteAllText($Out, $text, (New-Object System.Text.UTF8Encoding($false)))
Write-Host ''
Write-Host "wrote $Out ($((($text -split "`n").Count)) lines)" -ForegroundColor Green
Write-Host ("  native components: {0}   rust: see section 3   js: {1} shipped / {2} build-time" -f `
        @($sources.components).Count, $prod.Count, $dev.Count)
if ($violations.Count -gt 0) {
    throw "$($violations.Count) JS package(s) outside the reviewed licence allow-list (see the warning above)"
}
