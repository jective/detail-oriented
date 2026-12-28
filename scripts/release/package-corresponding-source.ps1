<#
.SYNOPSIS
  Assemble the corresponding source that is published next to the DetailOriented Pro installers.

.DESCRIPTION
  DetailOriented Pro is GPL-3.0-or-later and ships GPL and LGPL native components (x265, FFTW,
  Poppler, libheif, libde265, libvips, GLib, cairo, Pango and others - see
  third_party/THIRD-PARTY-NOTICES.md). Whoever distributes a binary has to offer its source.
  One archive covers the Windows, macOS and Linux installers of a release:

    app/          the tracked application source at the released commit (git archive HEAD),
                  including every build script, patch, pin and lock file
    notices/      THIRD-PARTY-NOTICES.md and every licence text
    upstream/     the source of the native components, as verified archives:
                    - everything the macOS and Linux builds compile
                    - everything in the Windows libvips bundle, with its build recipe
                    - the helpers we compile on every platform, with our patches applied
                    - cargo-vendor.tar.gz: every crate in Cargo.lock
    SOURCES.md    what is in here and how to rebuild
    SHA256SUMS    checksum of every file in the archive

  Downloads are cached in target/source-cache and checked against
  third_party/native-manifest.json.

.PARAMETER OutDir
  Where to write the archive. Default: target/release-artifacts.

.PARAMETER Version
  Version string used in the archive name. Default: the `version` field of
  src-tauri/tauri.conf.json.

.PARAMETER NoArchive
  Leave the staged directory and skip creating the .tar.gz (useful for inspecting the layout).
#>
[CmdletBinding()]
param(
    [string]$OutDir,
    [string]$Version,
    [switch]$NoArchive
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not $OutDir) { $OutDir = Join-Path $Root 'target/release-artifacts' }
if (-not $Version) {
    $Version = (Get-Content (Join-Path $Root 'src-tauri/tauri.conf.json') -Raw | ConvertFrom-Json).version
}

$git = (Get-Command git -ErrorAction Stop).Source
$commit = (& $git -C $Root rev-parse HEAD 2>$null)
if ($LASTEXITCODE -ne 0 -or -not $commit) { $commit = '(not a git checkout)' } else { $commit = $commit.Trim() }
$dirty = (& $git -C $Root status --porcelain 2>$null)
$isDirty = [bool]$dirty

$name = "detailoriented-pro-$Version-corresponding-source"
$stage = Join-Path $Root "target/corresponding-source/$name"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage, $OutDir | Out-Null

function Say($m) { Write-Host $m -ForegroundColor Cyan }
function Copy-Into {
    param([string]$From, [string]$To)
    $src = Join-Path $Root $From
    if (-not (Test-Path $src)) { Write-Warning "skipping missing $From"; return }
    $dst = Join-Path $stage $To
    New-Item -ItemType Directory -Force (Split-Path -Parent $dst) | Out-Null
    if ((Get-Item $src) -is [System.IO.DirectoryInfo]) {
        New-Item -ItemType Directory -Force $dst | Out-Null
        Copy-Item -Recurse -Force "$src/*" $dst
    } else {
        Copy-Item -Force $src $dst
    }
}

# ---------------------------------------------------------------- 1. application source

Say '[1/5] application source (git archive HEAD)'
$appDir = Join-Path $stage 'app'
New-Item -ItemType Directory -Force $appDir | Out-Null
$sourceMode = 'git archive HEAD'
& $git -C $Root rev-parse --verify --quiet HEAD | Out-Null
if ($LASTEXITCODE -eq 0) {
    $tar = Join-Path $stage 'app.tar'
    & $git -C $Root archive --format=tar -o $tar HEAD
    if ($LASTEXITCODE -ne 0) { throw 'git archive failed' }
    & "$env:SystemRoot\System32\tar.exe" -xf $tar -C $appDir
    Remove-Item -Force $tar
} else {
    # A repository with no commit yet (the state during initial development). Fall back to the
    # git INDEX, which is still an exact, ignore-respecting list of the tracked source - never
    # a blind directory copy, which would sweep in target/, node_modules/ and native/.
    $sourceMode = 'git ls-files (index; the repository has no commit yet)'
    Write-Warning 'the repository has no commit; packaging the git index instead. A real release must be made from a commit.'
    $files = & $git -C $Root ls-files -z
    if ($LASTEXITCODE -ne 0 -or -not $files) { throw 'git ls-files produced nothing - is this a git checkout?' }
    foreach ($rel in ($files -split "`0" | Where-Object { $_ })) {
        $src = Join-Path $Root $rel
        if (-not (Test-Path $src)) { continue }
        $dst = Join-Path $appDir $rel
        New-Item -ItemType Directory -Force (Split-Path -Parent $dst) | Out-Null
        Copy-Item -Force $src $dst
    }
}
$appFiles = (Get-ChildItem $appDir -Recurse -File).Count
Say "      $appFiles tracked files ($sourceMode)"
if ($isDirty) {
    Write-Warning 'the working tree has uncommitted changes; they are NOT in the archive. Commit before making a release archive.'
}

# ---------------------------------------------------------------- 2. notices

Say '[2/5] notices and licence texts'
Copy-Into 'third_party/THIRD-PARTY-NOTICES.md' 'notices/THIRD-PARTY-NOTICES.md'
Copy-Into 'third_party/licenses' 'notices/licenses'
Copy-Into 'LICENSE' 'notices/LICENSE-DetailOriented-Pro.txt'

# ---------------------------------------------------------------- 3. upstream sources

Say '[3/5] upstream sources'
$native = Get-Content (Join-Path $Root 'third_party/native-manifest.json') -Raw | ConvertFrom-Json
$upstreamDir = Join-Path $stage 'upstream'
$cache = Join-Path $Root 'target/source-cache'
$work = Join-Path $Root 'target/corresponding-source/work'
if (Test-Path $work) { Remove-Item -Recurse -Force $work }
New-Item -ItemType Directory -Force $upstreamDir, $cache, $work | Out-Null
$tarExe = "$env:SystemRoot\System32\tar.exe"
$rows = New-Object System.Collections.ArrayList

# 3a. release archives, verified against the manifest.
$archives = @{}
foreach ($set in @(@{ list = $native.unix.from_source; used = 'macOS, Linux' }, @{ list = $native.windows_bundle_sources; used = 'Windows' })) {
    foreach ($a in $set.list) {
        if (-not $a.sha256) { continue }   # taken from git in 3b
        if ($archives.ContainsKey($a.sha256)) { $archives[$a.sha256].used += ", $($set.used)"; continue }
        $archives[$a.sha256] = @{ id = $a.id; version = $a.version; url = $a.url; sha256 = $a.sha256; used = $set.used }
    }
}
$archives.Values | ForEach-Object -ThrottleLimit 6 -Parallel {
    $file = Join-Path $using:cache $_.sha256
    if (-not (Test-Path $file)) {
        & "$env:SystemRoot\System32\curl.exe" -fsSL --retry 3 -o "$file.part" $_.url
        if ($LASTEXITCODE -ne 0) { throw "download failed: $($_.url)" }
        Move-Item -Force "$file.part" $file
    }
    $got = (Get-FileHash -Algorithm SHA256 -LiteralPath $file).Hash.ToLowerInvariant()
    if ($got -ne $_.sha256) { throw "SHA-256 mismatch for $($_.url): expected $($_.sha256), got $got" }
}
foreach ($a in $archives.Values | Sort-Object { $_.id }, { $_.used }) {
    $ext = if ($a.url -match '\.(tar\.\w+|tgz)$') { $Matches[0] } else { '.tar.gz' }
    $name2 = "$($a.id)-$($a.version -replace ' .*', '')$ext"
    if (Test-Path (Join-Path $upstreamDir $name2)) { $name2 = "$($a.id)-$($a.version -replace ' .*', '')-$($a.sha256.Substring(0, 8))$ext" }
    Copy-Item (Join-Path $cache $a.sha256) (Join-Path $upstreamDir $name2)
    [void]$rows.Add("| ``upstream/$name2`` | $($a.used) | <$($a.url)> | no |")
}
Say "      $($archives.Count) archives verified"

# 3b. git checkouts at the pinned commit, with our patches applied.
$checkouts = @($native.built_from_source | ForEach-Object {
        @{ id = $_.id; repo = $_.repo; rev = $_.commit; submodules = @($_.submodules); patches = @($_.patches); used = $(if ($_.id -in 'jpegli', 'x265', 'libde265', 'libheif') { 'all' } else { 'Windows' }) }
    })
$checkouts += @($native.unix.from_source | Where-Object { $_.repo } | ForEach-Object {
        @{ id = $_.id; repo = $_.repo; rev = $_.ref; submodules = @('third_party/skcms'); patches = @(); used = 'macOS, Linux' }
    })
foreach ($c in $checkouts) {
    $label = "$($c.id)-$(if ($c.rev -match '^[0-9a-f]{40}$') { $c.rev.Substring(0, 12) } else { $c.rev })-git"
    $dst = Join-Path $work $label
    Say "      $label"
    & $git init --quiet $dst
    & $git -C $dst config core.autocrlf false
    & $git -C $dst config core.longpaths true
    & $git -C $dst fetch --quiet --depth 1 $c.repo $c.rev 2>$null
    if ($LASTEXITCODE -eq 0) { & $git -C $dst -c advice.detachedHead=false checkout --quiet FETCH_HEAD }
    else {
        # Some servers do not serve a bare commit id.
        & $git -C $dst fetch --quiet --tags $c.repo '+refs/heads/*:refs/remotes/o/*'
        & $git -C $dst -c advice.detachedHead=false checkout --quiet $c.rev
    }
    if ($LASTEXITCODE -ne 0) { throw "could not check out $($c.rev) of $($c.repo)" }
    foreach ($p in $c.patches) {
        if (-not $p) { continue }
        & $git -C $dst apply --ignore-whitespace --whitespace=nowarn (Join-Path $Root $p.file)
        if ($LASTEXITCODE -ne 0) { throw "patch $($p.file) did not apply to $($c.id)" }
    }
    foreach ($m in $c.submodules) {
        if (-not $m) { continue }
        & $git -C $dst submodule --quiet update --init --recursive --depth 1 $m
        if ($LASTEXITCODE -ne 0) { throw "submodule $m of $($c.id) failed" }
    }
    & $tarExe -czf (Join-Path $upstreamDir "$label.tar.gz") --exclude '.git' -C $work $label
    if ($LASTEXITCODE -ne 0) { throw "tar failed for $label" }
    [void]$rows.Add("| ``upstream/$label.tar.gz`` | $($c.used) | <$($c.repo)> @ ``$($c.rev)`` | $(if (@($c.patches | Where-Object { $_ }).Count) { 'yes, see `app/third_party/patches/`' } else { 'no' }) |")
}

# 3c. the Rust crates.
Say '      cargo vendor'
Push-Location $Root
try {
    & cargo vendor --quiet --locked (Join-Path $work 'cargo-vendor') | Set-Content (Join-Path $work 'config.toml')
    if ($LASTEXITCODE -ne 0) { throw 'cargo vendor failed' }
} finally { Pop-Location }
& $tarExe -czf (Join-Path $upstreamDir 'cargo-vendor.tar.gz') -C $work cargo-vendor
if ($LASTEXITCODE -ne 0) { throw 'tar failed for cargo-vendor' }
[void]$rows.Add('| `upstream/cargo-vendor.tar.gz` | all | every crate in `Cargo.lock` | no |')
Remove-Item -Recurse -Force $work

# ---------------------------------------------------------------- 4. SOURCES.md

Say '[4/5] SOURCES.md and checksums'
$prebuilt = ($native.windows_x64 | Where-Object { $_.id -ne 'libvips' } | ForEach-Object { "- $($_.project) $($_.version): <$($_.source)>" }) -join "`n"
$text = @"
# Corresponding source: DetailOriented Pro $Version

This is the source for the Windows, macOS and Linux installers of version $Version, provided
under section 6 of the GNU GPL v3 and the equivalent terms of the GNU LGPL.

- Application commit: ``$commit``
- Taken with: $sourceMode
- Working tree clean when packaged: $(if ($isDirty) { '**no**' } else { 'yes' })

## Rebuilding

``app/`` is the complete application source, with its build scripts, compiler flags, patches and
lock files. ``app/docs/dev/building.md`` has the steps for each operating system. The scripts
download what they need and verify it; the same files are in ``upstream/`` if a download has
disappeared. To build the crates offline, unpack ``cargo-vendor.tar.gz`` and point Cargo at it
with a ``[source]`` replacement.

## Replacing an LGPL library

- Libraries that ship as separate files (libvips and, on Windows, everything in the libvips
  bundle; GLib on macOS): build your version and replace the file in the installed ``native``
  folder. On macOS, re-sign the app afterwards with ``codesign --force --deep --sign -``.
- libheif and libde265 are linked into ``heif-enc``, ``heif-dec`` and ``heif-info``, and on macOS and
  Linux libheif and libexif are linked into libvips. Change the source here, rebuild with
  ``app/scripts/native/build-heif.ps1`` or ``app/scripts/fetch-native.sh``, and replace the files.

## Upstream sources

| File | Used in | Origin | Patched by us |
|---|---|---|---|
$($rows -join "`n")

The Windows libvips bundle was built by its own project from the archives marked Windows;
``build-win64-mxe`` holds the patches and options it used.

## Prebuilt, permissively licensed

These Windows programs are the upstream projects' own release binaries. Their licences do not
require source to accompany them; it is at:

$prebuilt
"@
[System.IO.File]::WriteAllText((Join-Path $stage 'SOURCES.md'),
    ($text -replace "`r`n", "`n") + "`n", (New-Object System.Text.UTF8Encoding($false)))

# checksums of everything staged
$sums = New-Object System.Text.StringBuilder
Get-ChildItem $stage -Recurse -File | Sort-Object FullName | ForEach-Object {
    $rel = $_.FullName.Substring($stage.Length + 1) -replace '\\', '/'
    if ($rel -eq 'SHA256SUMS') { return }
    $h = (Get-FileHash -Algorithm SHA256 -LiteralPath $_.FullName).Hash.ToLowerInvariant()
    [void]$sums.AppendLine("$h  $rel")
}
[System.IO.File]::WriteAllText((Join-Path $stage 'SHA256SUMS'),
    ($sums.ToString() -replace "`r`n", "`n"), (New-Object System.Text.UTF8Encoding($false)))

# ---------------------------------------------------------------- 5. archive

if ($NoArchive) {
    Say "[5/5] staged (no archive): $stage"
    exit 0
}

Say '[5/5] creating the archive'
$archive = Join-Path $OutDir "$name.tar.gz"
if (Test-Path $archive) { Remove-Item -Force $archive }
& "$env:SystemRoot\System32\tar.exe" -czf $archive -C (Split-Path -Parent $stage) (Split-Path -Leaf $stage)
if ($LASTEXITCODE -ne 0) { throw 'tar failed' }
$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash.ToLowerInvariant()
[System.IO.File]::WriteAllText("$archive.sha256", "$hash  $(Split-Path -Leaf $archive)`n",
    (New-Object System.Text.UTF8Encoding($false)))

$sizeMb = [math]::Round((Get-Item $archive).Length / 1MB, 1)
Write-Host ''
Write-Host "corresponding source: $archive ($sizeMb MB)" -ForegroundColor Green
Write-Host "sha256: $hash"
Write-Host "upstream files: $($rows.Count)"
if ($isDirty) {
    Write-Warning 'PACKAGED FROM A DIRTY WORKING TREE - the archive does not correspond to your local build.'
}
