<#
.SYNOPSIS
  Fetch, verify and lay out the prebuilt native dependencies for Windows x64.

.DESCRIPTION
  Developer prerequisite (end users never run this: the installer bundles the result).
  Downloads the exact pinned release archives recorded in third_party/native-manifest.json,
  verifies SHA-256, extracts them, and produces:

    native/win-x64/bin/     libvips DLLs + vips-modules + helper executables (avifenc, avifdec,
                            ssimulacra2, butteraugli_main, cjxl, djxl, jxlinfo)
    native/win-x64/lib/     MSVC import libraries renamed to the names rustc expects
                            (vips.lib, glib-2.0.lib, gobject-2.0.lib, jxl.lib, jxl_threads.lib)
    native/win-x64/include/ headers (for reference / bindgen audits)
    native/win-x64/licenses/ license texts copied from the archives
    native/dist/            runtime payload copied by the Tauri bundler (bin only)

  The libjxl release zip uses Deflate64, which Windows' bsdtar cannot read; this script
  therefore fetches the official 7-Zip console extractor (7zr.exe, pinned by hash) and uses
  the .7z artifact instead.

.PARAMETER Clean
  Remove native/win-x64 before laying out.
#>
[CmdletBinding()]
param([switch]$Clean)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$Manifest = Get-Content (Join-Path $Root 'third_party/native-manifest.json') -Raw | ConvertFrom-Json
$Downloads = Join-Path $Root 'vendor/downloads'
$Extract = Join-Path $Root 'vendor/extract-win-x64'
$Out = Join-Path $Root 'native/win-x64'
$Dist = Join-Path $Root 'native/dist'
New-Item -ItemType Directory -Force $Downloads, $Extract | Out-Null
if ($Clean -and (Test-Path $Out)) { Remove-Item -Recurse -Force $Out }
New-Item -ItemType Directory -Force "$Out/bin", "$Out/lib", "$Out/include", "$Out/licenses", $Dist | Out-Null

function Get-Verified([string]$Url, [string]$Name, [string]$Sha256) {
    $dest = Join-Path $Downloads $Name
    if (-not (Test-Path $dest)) {
        Write-Host "Downloading $Name"
        Invoke-WebRequest -Uri $Url -OutFile $dest -UseBasicParsing
    }
    $actual = (Get-FileHash -Algorithm SHA256 $dest).Hash.ToLowerInvariant()
    if ($actual -ne $Sha256.ToLowerInvariant()) {
        Remove-Item $dest
        throw "SHA-256 mismatch for $Name`n expected $Sha256`n actual   $actual"
    }
    return $dest
}

# 1. 7zr (for the Deflate64/BCJ2 libjxl artifact)
$sz = $Manifest.tools.'7zr'
$SevenZr = Get-Verified $sz.url '7zr.exe' $sz.sha256

foreach ($comp in $Manifest.windows_x64) {
    $archive = Get-Verified $comp.url $comp.file $comp.sha256
    $dir = Join-Path $Extract $comp.id
    if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
    New-Item -ItemType Directory -Force $dir | Out-Null
    Write-Host "Extracting $($comp.file)"
    if ($comp.file.EndsWith('.7z')) {
        & $SevenZr x -y "-o$dir" $archive | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "7zr failed on $($comp.file)" }
    } else {
        & "$env:SystemRoot\System32\tar.exe" -xf $archive -C $dir
        if ($LASTEXITCODE -ne 0) { throw "tar failed on $($comp.file)" }
    }
    foreach ($copy in $comp.copy) {
        $src = Join-Path $dir $copy.from
        $dst = Join-Path $Out $copy.to
        New-Item -ItemType Directory -Force (Split-Path -Parent $dst) | Out-Null
        if ((Get-Item $src) -is [System.IO.DirectoryInfo]) {
            # The destination must exist as a DIRECTORY first: without this, Copy-Item copies
            # each source file onto the same destination path in turn and $dst ends up as a
            # file holding whichever licence sorted last (observed 2026-09-08: the whole
            # libjxl licences directory collapsed into a single file containing LICENSE.zlib).
            New-Item -ItemType Directory -Force $dst | Out-Null
            Copy-Item -Recurse -Force "$src\*" $dst
        } else {
            Copy-Item -Force $src $dst
        }
    }
}

# The upstream-prebuilt libavif tools import vcruntime140.dll dynamically (see
# third_party/native-manifest.json "windows_runtime"). Copy it from the Visual Studio Build Tools
# redistributable directory so a clean machine does not need the VC redist installed.
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path $vswhere) {
    $vsRoot = & $vswhere -latest -products * -property installationPath 2>$null
    $crt = Get-ChildItem -Path (Join-Path $vsRoot 'VC\Redist\MSVC') -Recurse -Filter vcruntime140.dll -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\Microsoft\.VC\d+\.CRT\\' -and $_.FullName -notmatch 'debug|onecore' } |
        Select-Object -First 1
    if ($crt) {
        Copy-Item -Force $crt.FullName "$Out/bin/vcruntime140.dll"
        Write-Host "Copied VC runtime: $($crt.FullName)"
    } else { Write-Warning "vcruntime140.dll not found under $vsRoot; avifenc/avifdec will need the VC redistributable on the target machine" }
} else { Write-Warning "vswhere.exe not found; vcruntime140.dll not copied" }

# Runtime payload for the bundler: everything in bin/ (DLLs, modules, helper exes) + licenses.
# `Copy-Item -Recurse <dir> <existing dir>` nests (dist/licenses/licenses), so the licence tree
# is replaced rather than copied onto itself.
Copy-Item -Recurse -Force "$Out/bin/*" $Dist
$DistLic = Join-Path $Dist 'licenses'
if (Test-Path $DistLic) { Remove-Item -Recurse -Force $DistLic }
New-Item -ItemType Directory -Force $DistLic | Out-Null
Copy-Item -Recurse -Force "$Out/licenses/*" $DistLic

Write-Host "Native layout complete:"
Get-ChildItem "$Out/lib" | Select-Object -ExpandProperty Name | ForEach-Object { "  lib/$_" }
Get-ChildItem "$Out/bin" -Filter *.exe | Select-Object -ExpandProperty Name | ForEach-Object { "  bin/$_" }
