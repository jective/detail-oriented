<#
.SYNOPSIS
  Build the HEIC (HEIF/HEVC) helper executables from source for Windows x64:
  heif-enc.exe, heif-dec.exe, heif-info.exe.

.DESCRIPTION
  No prebuilt HEVC-enabled libheif exists for Windows, and the libvips 8.18.6 bundle
  deliberately omits x265/libde265 (its libheif does AV1 only). This script therefore builds
  the whole chain from pinned sources recorded in third_party/native-manifest.json
  (built_from_source):

      zlib          -> static, needed by libpng
      libpng        -> static, PNG input for heif-enc / PNG output for heif-dec
      libjpeg-turbo -> static, JPEG input for heif-enc / JPEG output for heif-dec
      x265          -> static HEVC encoder (GPL-2.0-or-later), ENABLE_ASSEMBLY=ON via NASM,
                       8-bit build, plus 10-bit and 12-bit libraries merged in (multilib)
                       unless -SkipHighBitDepth
      libde265      -> static HEVC decoder (LGPL-3.0-or-later)
      libheif       -> static, WITH_X265 + WITH_LIBDE265, aom encoder/decoder OFF
                       (AVIF is handled by the libavif tools), examples ON

  Everything is compiled with MSVC and /MT (static CRT) so the three helpers need no extra
  DLL; that is asserted with dumpbin /dependents. Install goes to native/win-x64/bin/.

  Re-runnable: sources are reused, each CMake build tree is incremental, and the install and
  verification steps are idempotent.

  Logs: target/native-logs/build-heif*.log

.PARAMETER Clean
  Delete all HEIF-related build trees and the staging prefix before building.

.PARAMETER SkipHighBitDepth
  Build x265 as 8-bit only (Main profile). Without the multilib, heif-enc cannot produce
  Main10/Main12 output and the verification skips the 10-bit round trip.

.PARAMETER SkipVerify
  Install without running the verification suite. Downgrades the recorded status.

.PARAMETER UseClangCl
  Force clang-cl (requires bootstrap-tools.ps1 -WithLLVM). Default is MSVC.
#>
[CmdletBinding()]
param(
    [switch]$Clean,
    [switch]$SkipHighBitDepth,
    [switch]$SkipVerify,
    [switch]$UseClangCl
)

$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/common.ps1"

$log = Start-DoLog 'build-heif'
Write-DoStep "build-heif log=$log"

$ManifestPath = Join-Path $DoRoot 'third_party/native-manifest.json'
$Manifest = Get-Content $ManifestPath -Raw | ConvertFrom-Json
function Get-Pin([string]$id) {
    $p = $Manifest.built_from_source | Where-Object { $_.id -eq $id }
    if (-not $p) { throw "no built_from_source entry with id '$id' in $ManifestPath" }
    return $p
}

Add-DoToolPath -Names @('cmake', 'ninja', 'nasm')
Enter-DoMsvcEnv

$cmake = Join-Path $DoTools 'cmake/bin/cmake.exe'
$ninja = Join-Path $DoTools 'ninja/bin/ninja.exe'
$nasm = Join-Path $DoTools 'nasm/bin/nasm.exe'
$Prefix = Join-Path $DoBuild 'heif-prefix'

if ($Clean) {
    foreach ($d in @('heif-prefix', 'zlib-build', 'libpng-build', 'libjpeg-turbo-build',
            'libtiff-build', 'x265-build-8', 'x265-build-8-multilib', 'x265-build-10',
            'x265-build-12', 'libde265-build', 'libheif-build')) {
        $p = Join-Path $DoBuild $d
        if (Test-Path $p) { Remove-Item -Recurse -Force $p }
    }
}
New-Item -ItemType Directory -Force $Prefix | Out-Null
$PrefixFwd = ($Prefix -replace '\\', '/')

$compiler = if ($UseClangCl) { 'clang-cl' } else { 'msvc' }
if ($compiler -eq 'clang-cl') { Add-DoToolPath -Names @('llvm') }
$compilerArgs = if ($compiler -eq 'clang-cl') {
    $cc = (Join-Path $DoTools 'llvm/bin/clang-cl.exe') -replace '\\', '/'
    @("-DCMAKE_C_COMPILER=$cc", "-DCMAKE_CXX_COMPILER=$cc")
} else {
    @('-DCMAKE_C_COMPILER=cl', '-DCMAKE_CXX_COMPILER=cl')
}

# Shared configure flags. CMAKE_POLICY_VERSION_MINIMUM is required because x265 4.1 still
# declares cmake_minimum_required(VERSION 2.8.8) and CMake 4.x refuses < 3.5 without it.
$BaseArgs = @(
    '-G', 'Ninja',
    "-DCMAKE_MAKE_PROGRAM=$ninja",
    '-DCMAKE_BUILD_TYPE=Release',
    '-DCMAKE_POLICY_DEFAULT_CMP0091=NEW',
    '-DCMAKE_POLICY_VERSION_MINIMUM=3.5',
    '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded',
    "-DCMAKE_INSTALL_PREFIX=$PrefixFwd",
    "-DCMAKE_PREFIX_PATH=$PrefixFwd",
    '-DBUILD_TESTING=OFF'
) + $compilerArgs

function Invoke-Component {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][string]$SourceDir,
        [Parameter(Mandatory)][string]$BuildDir,
        [string[]]$Args = @(),
        [string[]]$Targets = @(),
        [switch]$NoInstall
    )
    Write-DoStep "$Name : configure"
    New-Item -ItemType Directory -Force $BuildDir | Out-Null
    Invoke-DoExe $cmake (@('-S', $SourceDir, '-B', $BuildDir) + $BaseArgs + $Args) `
        -LogName "build-heif-$Name-configure" | Out-Null
    Write-DoStep "$Name : build"
    $b = @('--build', $BuildDir, '--parallel')
    if ($Targets.Count -gt 0) { $b += @('--target') + $Targets }
    Invoke-DoExe $cmake $b -LogName "build-heif-$Name-compile" | Out-Null
    if (-not $NoInstall) {
        Write-DoStep "$Name : install"
        Invoke-DoExe $cmake @('--install', $BuildDir) -LogName "build-heif-$Name-install" | Out-Null
    }
}

# Copy a produced static library under the extra names CMake's Find modules look for.
# Upstream static-library names differ per project and per platform (zlib 1.3.2 installs
# "zs.lib" on Windows, libpng "libpng16_static.lib", libjpeg-turbo "jpeg-static.lib"), while
# libheif's Find modules and CMake's FindPNG/FindJPEG/FindZLIB look for the plain names.
function Add-LibAlias {
    param(
        [Parameter(Mandatory)][string[]]$Candidates,   # exact names or wildcard patterns
        [Parameter(Mandatory)][string[]]$Aliases,
        [Parameter(Mandatory)][string]$What
    )
    $libDir = Join-Path $Prefix 'lib'
    $src = $null
    foreach ($c in $Candidates) {
        $hit = @(Get-ChildItem $libDir -Filter $c -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -notmatch 'd\.lib$' })
        if ($hit.Count -gt 0) { $src = $hit[0].FullName; break }
    }
    if (-not $src) {
        $have = (Get-ChildItem $libDir -Filter '*.lib' -ErrorAction SilentlyContinue |
            Select-Object -ExpandProperty Name) -join ', '
        throw "no $What static library found in $libDir (looked for $($Candidates -join ', '); present: $have)"
    }
    foreach ($a in $Aliases) {
        $dst = Join-Path $libDir $a
        if ($src -ne $dst) { Copy-Item -Force $src $dst }
    }
    Write-DoStep "$What static lib: $(Split-Path -Leaf $src) (aliased as $($Aliases -join ', '))"
    return $src
}

# ---------------------------------------------------------------- 1. zlib

$zlibPin = Get-Pin 'zlib'
$zlibSrc = Join-Path $DoBuild 'zlib'
Invoke-DoGitCheckout -Url $zlibPin.repo -Dir $zlibSrc -Commit $zlibPin.commit | Out-Null
Invoke-DoApplyPatches -Dir $zlibSrc -Patches @($zlibPin.patches | ForEach-Object { $_.file })
Invoke-Component -Name 'zlib' -SourceDir $zlibSrc -BuildDir (Join-Path $DoBuild 'zlib-build') -Args @(
    '-DZLIB_BUILD_SHARED=OFF',
    '-DZLIB_BUILD_STATIC=ON',
    '-DZLIB_BUILD_TESTING=OFF',
    '-DZLIB_INSTALL=ON'
)
Add-LibAlias -What 'zlib' -Candidates @('zs.lib','zlibstatic.lib','zlib.lib') -Aliases @('zlib.lib','zlibstatic.lib','z.lib') | Out-Null

# ---------------------------------------------------------------- 2. libpng

$pngPin = Get-Pin 'libpng'
$pngSrc = Join-Path $DoBuild 'libpng'
Invoke-DoGitCheckout -Url $pngPin.repo -Dir $pngSrc -Commit $pngPin.commit | Out-Null
Invoke-DoApplyPatches -Dir $pngSrc -Patches @($pngPin.patches | ForEach-Object { $_.file })
Invoke-Component -Name 'libpng' -SourceDir $pngSrc -BuildDir (Join-Path $DoBuild 'libpng-build') -Args @(
    '-DPNG_SHARED=OFF',
    '-DPNG_STATIC=ON',
    '-DPNG_TOOLS=OFF',
    '-DPNG_TESTS=OFF',
    '-DPNG_FRAMEWORK=OFF',
    '-DZLIB_USE_STATIC_LIBS=ON',
    "-DZLIB_ROOT=$PrefixFwd"
)
Add-LibAlias -What 'libpng' -Candidates @('libpng16_static.lib','libpng16.lib','libpng*.lib','png*.lib') -Aliases @('png.lib','libpng16.lib','png16.lib') | Out-Null

# ---------------------------------------------------------------- 3. libjpeg-turbo

$jpgPin = Get-Pin 'libjpeg-turbo'
$jpgSrc = Join-Path $DoBuild 'libjpeg-turbo'
Invoke-DoGitCheckout -Url $jpgPin.repo -Dir $jpgSrc -Commit $jpgPin.commit | Out-Null
Invoke-DoApplyPatches -Dir $jpgSrc -Patches @($jpgPin.patches | ForEach-Object { $_.file })
Invoke-Component -Name 'libjpeg-turbo' -SourceDir $jpgSrc -BuildDir (Join-Path $DoBuild 'libjpeg-turbo-build') -Args @(
    '-DENABLE_SHARED=OFF',
    '-DENABLE_STATIC=ON',
    '-DWITH_TURBOJPEG=OFF',
    '-DWITH_TOOLS=OFF',
    '-DWITH_TESTS=OFF',
    '-DWITH_SIMD=ON',
    '-DREQUIRE_SIMD=ON',
    '-DWITH_CRT_DLL=OFF',
    "-DCMAKE_ASM_NASM_COMPILER=$($nasm -replace '\\','/')"
)
Add-LibAlias -What 'libjpeg-turbo' -Candidates @('jpeg-static.lib','jpeg.lib','libjpeg.lib','jpeg*.lib') -Aliases @('jpeg.lib','libjpeg.lib','jpeg-static.lib') | Out-Null

# ---------------------------------------------------------------- 3b. libtiff

# Not optional: libheif 1.23.4 fails to link heif-enc without it (see the pin_reason in
# third_party/native-manifest.json). It also gives heif-enc real TIFF input.
$tiffPin = Get-Pin 'libtiff'
$tiffSrc = Join-Path $DoBuild 'libtiff'
Invoke-DoGitCheckout -Url $tiffPin.repo -Dir $tiffSrc -Commit $tiffPin.commit | Out-Null
Invoke-DoApplyPatches -Dir $tiffSrc -Patches @($tiffPin.patches | ForEach-Object { $_.file })
Invoke-Component -Name 'libtiff' -SourceDir $tiffSrc -BuildDir (Join-Path $DoBuild 'libtiff-build') -Args @(
    '-DBUILD_SHARED_LIBS=OFF',
    '-Dtiff-tools=OFF',
    '-Dtiff-tests=OFF',
    '-Dtiff-contrib=OFF',
    '-Dtiff-docs=OFF',
    '-Dtiff-deprecated=OFF',
    '-Dtiff-install=ON',
    '-Djpeg=ON',
    '-Dzlib=ON',
    '-Dold-jpeg=OFF',
    '-Djbig=OFF',
    '-Dlerc=OFF',
    '-Dlzma=OFF',
    '-Dzstd=OFF',
    '-Dwebp=OFF',
    '-Dlibdeflate=OFF',
    '-DZLIB_USE_STATIC_LIBS=ON',
    "-DZLIB_ROOT=$PrefixFwd"
)
Add-LibAlias -What 'libtiff' -Candidates @('tiff.lib', 'libtiff.lib', 'tiff*.lib') -Aliases @('tiff.lib', 'libtiff.lib') | Out-Null

# ---------------------------------------------------------------- 4. x265

$x265Pin = Get-Pin 'x265'
$x265Src = Join-Path $DoBuild 'x265'
Invoke-DoGitCheckout -Url $x265Pin.repo -Dir $x265Src -Commit $x265Pin.commit | Out-Null
Invoke-DoApplyPatches -Dir $x265Src -Patches @($x265Pin.patches | ForEach-Object { $_.file })
$x265Source = Join-Path $x265Src 'source'

# Options common to every x265 depth build.
#   ENABLE_ASSEMBLY=ON + CMAKE_ASM_NASM_COMPILER  -> the whole point of shipping NASM
#   ENABLE_SHARED=OFF, ENABLE_CLI=OFF             -> we link the static lib into heif-*
#   STATIC_LINK_CRT=ON                            -> /MT, matches every other component
#   ENABLE_HDR10_PLUS=OFF, ENABLE_LIBVMAF=OFF     -> not used by libheif
$x265Common = @(
    '-DENABLE_ASSEMBLY=ON',
    "-DCMAKE_ASM_NASM_COMPILER=$($nasm -replace '\\','/')",
    '-DENABLE_SHARED=OFF',
    '-DENABLE_CLI=OFF',
    '-DSTATIC_LINK_CRT=ON',
    '-DENABLE_HDR10_PLUS=OFF',
    '-DENABLE_LIBVMAF=OFF',
    '-DENABLE_PIC=OFF'
)

$x265Depths = @('8')
$x265BuiltDepths = @('8-bit Main')
$x265MultilibNote = ''

function Build-X265Depth {
    param(
        [Parameter(Mandatory)][string]$Depth,   # '8' | '10' | '12'
        [string]$Variant = '',                  # build-dir suffix, e.g. 'multilib'
        [string[]]$Extra = @()
    )
    $tag = if ($Variant) { "$Depth-$Variant" } else { $Depth }
    $bld = Join-Path $DoBuild "x265-build-$tag"
    # Every depth-dependent switch is passed explicitly on every run so a stale CMake cache in
    # a reused build directory can never leak (e.g. LINKED_10BIT=ON surviving into a plain
    # 8-bit rebuild, which produces an x265.lib that cannot be linked).
    $depthArgs = switch ($Depth) {
        '10' { @('-DHIGH_BIT_DEPTH=ON', '-DMAIN12=OFF', '-DEXPORT_C_API=OFF') }
        '12' { @('-DHIGH_BIT_DEPTH=ON', '-DMAIN12=ON', '-DEXPORT_C_API=OFF') }
        default { @('-DHIGH_BIT_DEPTH=OFF', '-DMAIN12=OFF', '-DEXPORT_C_API=ON') }
    }
    Write-DoStep "x265 $tag-bit : configure"
    New-Item -ItemType Directory -Force $bld | Out-Null
    Invoke-DoExe $cmake (@('-S', $x265Source, '-B', $bld) + $BaseArgs + $x265Common + $depthArgs + $Extra) `
        -LogName "build-heif-x265-$tag-configure" | Out-Null
    Write-DoStep "x265 $tag-bit : build"
    Invoke-DoExe $cmake @('--build', $bld, '--parallel', '--target', 'x265-static') `
        -LogName "build-heif-x265-$tag-compile" | Out-Null
    # MSVC keeps the target name: x265-static.lib (OUTPUT_NAME x265 applies on non-MSVC only).
    $lib = $null
    foreach ($n in @('x265-static.lib', 'x265.lib')) {
        $c = Join-Path $bld $n
        if (Test-Path $c) { $lib = $c; break }
    }
    if (-not $lib) {
        $have = (Get-ChildItem $bld -Filter '*.lib' | Select-Object -ExpandProperty Name) -join ', '
        throw "x265 $tag-bit: no static library produced in $bld (present: $have)"
    }
    return $lib
}

$noLink = @('-DLINKED_10BIT=OFF', '-DLINKED_12BIT=OFF', '-DEXTRA_LIB=')
$x265Merged = Join-Path $DoBuild 'x265-merged.lib'
$x265ConfigDir = Join-Path $DoBuild 'x265-build-8'
$x265Lib8 = Build-X265Depth -Depth '8' -Extra $noLink

if (-not $SkipHighBitDepth) {
    try {
        # x265's documented multilib recipe: build 10-bit and 12-bit libraries with
        # EXPORT_C_API=OFF (which puts them in the x265_10bit / x265_12bit namespaces), then
        # build the 8-bit library with LINKED_10BIT/LINKED_12BIT so x265_api_get(10|12)
        # dispatches into them, then merge all three archives into one static library.
        $lib10 = Build-X265Depth -Depth '10' -Extra $noLink
        $lib12 = Build-X265Depth -Depth '12' -Extra $noLink
        $lib8m = Build-X265Depth -Depth '8' -Variant 'multilib' -Extra @(
            '-DLINKED_10BIT=ON',
            '-DLINKED_12BIT=ON',
            "-DEXTRA_LIB=$($lib10.Replace('\', '/'));$($lib12.Replace('\', '/'))"
        )
        Invoke-DoExe 'lib.exe' @('/nologo', '/ignore:4006', '/ignore:4221',
            "/OUT:$x265Merged", $lib8m, $lib10, $lib12) -LogName 'build-heif-x265-merge' | Out-Null
        $x265ConfigDir = Join-Path $DoBuild 'x265-build-8-multilib'
        $x265Depths = @('8', '10', '12')
        $x265BuiltDepths = @('8-bit Main', '10-bit Main10', '12-bit Main12 (multilib: three static archives merged with lib.exe)')
        Write-DoStep 'x265: 8/10/12-bit multilib merged'
    } catch {
        $x265MultilibNote = $_.Exception.Message
        Write-DoWarn "x265 multilib (10/12-bit) failed; continuing with the 8-bit build: $x265MultilibNote"
        Copy-Item -Force $x265Lib8 $x265Merged
        $x265Depths = @('8')
        $x265BuiltDepths = @('8-bit Main')
    }
} else {
    Copy-Item -Force $x265Lib8 $x265Merged
    $x265MultilibNote = 'skipped by -SkipHighBitDepth'
}

# Install x265 by hand: the CMake install target also installs the CLI/pkgconfig we disabled.
New-Item -ItemType Directory -Force (Join-Path $Prefix 'lib'), (Join-Path $Prefix 'include') | Out-Null
Copy-Item -Force $x265Merged (Join-Path $Prefix 'lib/x265.lib')
Copy-Item -Force (Join-Path $x265Source 'x265.h') (Join-Path $Prefix 'include/x265.h')
Copy-Item -Force (Join-Path $x265ConfigDir 'x265_config.h') (Join-Path $Prefix 'include/x265_config.h')
$x265Build = ((Get-Content (Join-Path $Prefix 'include/x265_config.h') |
        Select-String 'define X265_BUILD') -split '\s+')[-1]
Write-DoStep "x265: X265_BUILD=$x265Build, depths: $($x265BuiltDepths -join '; ')"

# ---------------------------------------------------------------- 5. libde265

$de265Pin = Get-Pin 'libde265'
$de265Src = Join-Path $DoBuild 'libde265'
Invoke-DoGitCheckout -Url $de265Pin.repo -Dir $de265Src -Commit $de265Pin.commit | Out-Null
Invoke-DoApplyPatches -Dir $de265Src -Patches @($de265Pin.patches | ForEach-Object { $_.file })
Invoke-Component -Name 'libde265' -SourceDir $de265Src -BuildDir (Join-Path $DoBuild 'libde265-build') -Args @(
    '-DBUILD_SHARED_LIBS=OFF',
    '-DENABLE_SDL=OFF',
    '-DENABLE_DECODER=OFF',
    '-DENABLE_ENCODER=OFF',
    '-DENABLE_SHERLOCK265=OFF',
    '-DENABLE_INTERNAL_DEVELOPMENT_TOOLS=OFF',
    '-DWITH_FUZZERS=OFF',
    '-DENABLE_SIMD=ON'
)
Add-LibAlias -What 'libde265' -Candidates @('de265.lib','libde265.lib','*de265*.lib') -Aliases @('de265.lib','libde265.lib') | Out-Null

# ---------------------------------------------------------------- 6. libheif

$heifPin = Get-Pin 'libheif'
$heifSrc = Join-Path $DoBuild 'libheif'
Invoke-DoGitCheckout -Url $heifPin.repo -Dir $heifSrc -Commit $heifPin.commit | Out-Null
Invoke-DoApplyPatches -Dir $heifSrc -Patches @($heifPin.patches | ForEach-Object { $_.file })
$heifBld = Join-Path $DoBuild 'libheif-build'
Invoke-Component -Name 'libheif' -SourceDir $heifSrc -BuildDir $heifBld -Args @(
    '-DBUILD_SHARED_LIBS=OFF',
    '-DENABLE_PLUGIN_LOADING=OFF',
    '-DWITH_X265=ON', '-DWITH_X265_PLUGIN=OFF',
    '-DWITH_LIBDE265=ON', '-DWITH_LIBDE265_PLUGIN=OFF',
    # AVIF is produced and consumed by the pinned libavif tools (avifenc/avifdec), so libheif
    # must not pull in a second AV1 stack.
    '-DWITH_AOM_ENCODER=OFF', '-DWITH_AOM_DECODER=OFF',
    '-DWITH_DAV1D=OFF', '-DWITH_RAV1E=OFF', '-DWITH_SvtEnc=OFF',
    '-DWITH_KVAZAAR=OFF', '-DWITH_X264=OFF', '-DWITH_UVG266=OFF',
    '-DWITH_VVDEC=OFF', '-DWITH_VVENC=OFF',
    '-DWITH_OpenH264_DECODER=OFF', '-DWITH_OpenH264_ENCODER=OFF',
    '-DWITH_FFMPEG_DECODER=OFF',
    '-DWITH_OpenJPEG_DECODER=OFF', '-DWITH_OpenJPEG_ENCODER=OFF',
    '-DWITH_OPENJPH_DECODER=OFF', '-DWITH_OPENJPH_ENCODER=OFF',
    '-DWITH_JPEG_DECODER=ON', '-DWITH_JPEG_ENCODER=ON',
    '-DWITH_UNCOMPRESSED_CODEC=OFF',
    '-DWITH_HEADER_COMPRESSION=OFF',
    # libsharpyuv would need a libwebp build; without it heif-enc has no sharp-yuv chroma
    # downsampling. Documented in docs/dev/native-deps.md.
    '-DWITH_LIBSHARPYUV=OFF',
    '-DWITH_EXAMPLES=ON',
    '-DWITH_EXAMPLE_HEIF_THUMB=OFF',
    '-DWITH_EXAMPLE_HEIF_VIEW=OFF',
    '-DWITH_GDK_PIXBUF=OFF',
    '-DWITH_REDUCED_VISIBILITY=OFF',
    '-DZLIB_USE_STATIC_LIBS=ON',
    "-DZLIB_ROOT=$PrefixFwd",
    # libde265's de265.h declares every entry point __declspec(dllimport) on Windows unless
    # LIBDE265_STATIC_BUILD is defined, and libheif's FindLIBDE265 does not define it. Without
    # this, linking heif.lib fails with 23 unresolved __imp_de265_* symbols.
    '-DCMAKE_C_FLAGS=/DLIBDE265_STATIC_BUILD',
    '-DCMAKE_CXX_FLAGS=/DLIBDE265_STATIC_BUILD'
)

$exes = @{}
foreach ($n in @('heif-enc', 'heif-dec', 'heif-info')) {
    $p = Join-Path $Prefix "bin/$n.exe"
    if (-not (Test-Path $p)) {
        $p = Join-Path $heifBld "examples/$n.exe"
        if (-not (Test-Path $p)) { throw "libheif example $n.exe was not produced" }
    }
    $exes[$n] = $p
}
Write-DoStep "libheif: built $($exes.Keys -join ', ')"

# ---------------------------------------------------------------- 7. verify

$verify = [ordered]@{}
$verify['x265 depths built'] = ($x265BuiltDepths -join '; ')
$verify['x265 X265_BUILD'] = $x265Build
if ($x265MultilibNote) { $verify['x265 multilib note'] = $x265MultilibNote }

if (-not $SkipVerify) {
    Write-DoStep 'heif: verifying'
    $vdir = Join-Path $DoBuild 'heif-verify'
    if (Test-Path $vdir) { Remove-Item -Recurse -Force $vdir }
    New-Item -ItemType Directory -Force $vdir | Out-Null
    $mkpng = Join-Path $PSScriptRoot 'make-test-png.py'
    $cmppng = Join-Path $PSScriptRoot 'png-compare.py'
    $python = (Get-Command python).Source

    # 7a. no extra DLLs and a static CRT
    foreach ($n in @('heif-enc', 'heif-dec', 'heif-info')) {
        $verify["$n dependents"] = (Test-DoStaticLink $exes[$n]) -join ', '
    }

    # 7b. identity
    $v = Invoke-DoExe $exes['heif-enc'] @('--version') -AllowFailure -LogName 'build-heif-version'
    $verify['heif-enc --version'] = (($v.Output | Where-Object { $_ -match '\S' }) -join ' | ').Trim()

    # 7c. encoder/decoder registration - proves x265 and libde265 really got linked in
    $le = Invoke-DoExe $exes['heif-enc'] @('--list-encoders') -LogName 'build-heif-list-encoders'
    $leText = ($le.Output -join "`n")
    $verify['heif-enc --list-encoders'] = $leText
    if ($leText -notmatch 'x265') { throw "heif-enc --list-encoders reports no x265 encoder:`n$leText" }
    $ld = Invoke-DoExe $exes['heif-dec'] @('--list-decoders') -LogName 'build-heif-list-decoders'
    $ldText = ($ld.Output -join "`n")
    $verify['heif-dec --list-decoders'] = $ldText
    if ($ldText -notmatch 'libde265') { throw "heif-dec --list-decoders reports no libde265 decoder:`n$ldText" }

    # 7d. exact x265 plugin parameter names/ranges, copied verbatim into
    #     docs/dev/native-deps.md for the Workstream A ParameterSpec
    $pl = Invoke-DoExe $exes['heif-enc'] @('-e', 'x265', '-P') -LogName 'build-heif-list-params'
    $plText = ($pl.Output -join "`n")
    $verify['heif-enc -e x265 -P'] = $plText
    foreach ($needed in @('quality', 'lossless', 'preset', 'tune', 'chroma')) {
        if ($plText -notmatch "(^|\s)$needed,") {
            throw "the x265 plugin no longer exposes the '$needed' parameter:`n$plText"
        }
    }

    # 7e. real round trips.
    # NOTE (verified 2026-09-07): heif-enc's option parser does NOT permute arguments, so
    # every option must precede the input filename. `heif-enc in.png -o out.heic -q 50`
    # silently falls through to the JPEG loader and fails with
    # "Can not load JPEG input image". Input format is chosen by FILE EXTENSION only.
    $png8 = Join-Path $vdir 'src.png'
    $png16 = Join-Path $vdir 'src16.png'
    Invoke-DoExe $python @($mkpng, $png8, '256', '192') | Out-Null
    Invoke-DoExe $python @($mkpng, $png16, '256', '192', '--depth16') | Out-Null

    $cases = @(
        @{ name = 'q50-420'; src = $png8; args = @('-q', '50', '-p', 'chroma=420'); lossless = $false },
        @{ name = 'lossless-444'; src = $png8; args = @('-L', '-p', 'chroma=444'); lossless = $true }
    )
    if ($x265Depths -contains '10') {
        $cases += @{ name = '10bit-q70-420'; src = $png16; args = @('-q', '70', '-b', '10', '-p', 'chroma=420'); lossless = $false }
    }

    foreach ($c in $cases) {
        $heic = Join-Path $vdir "out-$($c.name).heic"
        Invoke-DoExe $exes['heif-enc'] ($c.args + @('-o', $heic, $c.src)) `
            -LogName "build-heif-verify-enc-$($c.name)" | Out-Null
        if (-not (Test-Path $heic)) { throw "heif-enc produced no output for $($c.name)" }
        $size = (Get-Item $heic).Length

        $info = Invoke-DoExe $exes['heif-info'] @($heic) -LogName "build-heif-verify-info-$($c.name)"
        $infoText = ($info.Output -join "`n")
        $verify["heif-info $($c.name)"] =
        (($info.Output | Where-Object { $_ -match 'MIME|main brand|^image:|colorspace|bit depth' }) -join ' / ')

        $back = Join-Path $vdir "back-$($c.name).png"
        Invoke-DoExe $exes['heif-dec'] @('-o', $back, $heic) -LogName "build-heif-verify-dec-$($c.name)" | Out-Null
        if (-not (Test-Path $back)) { throw "heif-dec produced no output for $($c.name)" }

        $cmpArgs = @($cmppng, $c.src, $back)
        if ($c.lossless) { $cmpArgs += '--require-identical' }
        $cmp = Invoke-DoExe $python $cmpArgs -LogName "build-heif-verify-cmp-$($c.name)"
        $verify["roundtrip $($c.name)"] =
        "src $((Get-Item $c.src).Length) B -> heic $size B -> png $((Get-Item $back).Length) B; $(($cmp.Output -join ' '))"
        Write-DoStep "  round trip $($c.name): heic $size B; $(($cmp.Output -join ' '))"

        if ($c.name -eq '10bit-q70-420' -and $infoText -notmatch 'bit depth: 10') {
            throw "the 10-bit case did not produce a 10-bit image; heif-info said:`n$infoText"
        }
        if ($c.lossless -and $infoText -notmatch 'colorspace: RGB') {
            throw "lossless output is not RGB (matrix_coefficients=0); heif-info said:`n$infoText"
        }
    }
}

# ---------------------------------------------------------------- 8. install + record

New-Item -ItemType Directory -Force $DoNativeBin | Out-Null
foreach ($n in @('heif-enc', 'heif-dec', 'heif-info')) {
    Copy-Item -Force $exes[$n] (Join-Path $DoNativeBin "$n.exe")
}

$licRoot = Join-Path $DoNativeLic 'heic'
New-Item -ItemType Directory -Force $licRoot | Out-Null
$licSources = @(
    @{ id = 'x265'; dir = $x265Src; files = @('COPYING') },
    @{ id = 'libde265'; dir = $de265Src; files = @('COPYING') },
    @{ id = 'libheif'; dir = $heifSrc; files = @('COPYING', 'COPYING.LESSER') },
    @{ id = 'libpng'; dir = $pngSrc; files = @('LICENSE') },
    @{ id = 'zlib'; dir = $zlibSrc; files = @('LICENSE') },
    @{ id = 'libjpeg-turbo'; dir = $jpgSrc; files = @('LICENSE.md', 'README.ijg') },
    @{ id = 'libtiff'; dir = $tiffSrc; files = @('LICENSE.md') }
)
foreach ($ls in $licSources) {
    $d = Join-Path $licRoot $ls.id
    New-Item -ItemType Directory -Force $d | Out-Null
    foreach ($f in $ls.files) {
        $s = Join-Path $ls.dir $f
        if (Test-Path $s) { Copy-Item -Force $s (Join-Path $d $f) } else { Write-DoWarn "missing license file $s" }
    }
}

$dist = Join-Path $DoRoot 'native/dist'
if (Test-Path $dist) {
    foreach ($n in @('heif-enc', 'heif-dec', 'heif-info')) {
        Copy-Item -Force (Join-Path $DoNativeBin "$n.exe") $dist
    }
    Copy-Item -Recurse -Force $licRoot (Join-Path $dist 'licenses')
}

$status = if ($SkipVerify) { 'built-unverified' } else { 'built+verified' }
foreach ($id in @('zlib', 'libpng', 'libjpeg-turbo', 'libtiff', 'x265', 'libde265', 'libheif')) {
    $pin = Get-Pin $id
    $pin | Add-Member -NotePropertyName 'built_on' -NotePropertyValue (Get-Date -Format o) -Force
    $pin | Add-Member -NotePropertyName 'built_with' -NotePropertyValue $compiler -Force
    $pin | Add-Member -NotePropertyName 'status' -NotePropertyValue $status -Force
    if ($id -eq 'x265') {
        $pin | Add-Member -NotePropertyName 'bit_depths_built' -NotePropertyValue $x265BuiltDepths -Force
        $pin | Add-Member -NotePropertyName 'x265_build_number' -NotePropertyValue $x265Build -Force
    }
    foreach ($o in $pin.outputs) {
        $p = Join-Path $DoRoot $o.file
        $o.sha256 = Get-DoSha256 $p
        Write-DoStep "  $($o.file) sha256=$($o.sha256)"
    }
}
Set-DoJsonAtomic $ManifestPath $Manifest
Set-DoJsonAtomic (Join-Path $DoLogs 'heif-verify.json') ([ordered]@{
        compiler = $compiler
        pins     = @(foreach ($id in @('zlib', 'libpng', 'libjpeg-turbo', 'libtiff', 'x265', 'libde265', 'libheif')) {
                $p = Get-Pin $id; [ordered]@{ id = $id; ref = $p.ref; commit = $p.commit }
            })
        checks   = $verify
    })

Write-Host ''
Write-Host 'HEIC helpers installed:' -ForegroundColor Green
foreach ($k in $verify.Keys) { Write-Host ("  {0,-26} {1}" -f $k, (($verify[$k] -split "`n") -join ' / ')) }
