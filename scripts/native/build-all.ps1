<#
.SYNOPSIS
  One command to reproduce every native dependency for Windows x64.

.DESCRIPTION
  Runs, in order:

    1. scripts/fetch-native.ps1          prebuilt bundles (libvips, libjxl tools, libavif tools)
    2. scripts/native/bootstrap-tools.ps1  portable CMake/Ninja/NASM into tools/
    3. scripts/native/build-jpegli.ps1   cjpegli.exe, djpegli.exe
    4. scripts/native/build-heif.ps1     heif-enc.exe, heif-dec.exe, heif-info.exe
                                         (+ zlib/libpng/libjpeg-turbo/libtiff/x265/libde265)

  Everything is idempotent, so re-running after a partial failure is safe and cheap.
  Afterwards native/win-x64/ holds the full set and third_party/native-manifest.json records
  the SHA-256 of every produced binary.

  A summary table is printed at the end and written to target/native-logs/build-all.json.

.PARAMETER SkipFetch
  Do not re-run fetch-native.ps1 (use when native/win-x64 is already laid out).

.PARAMETER SkipHeif
  Do not build the HEIC helper chain (the slowest part: x265 8/10/12-bit).

.PARAMETER SkipHighBitDepth
  Passed through to build-heif.ps1: x265 8-bit only.

.PARAMETER Clean
  Passed through to the individual build scripts.

.PARAMETER WithLLVM
  Also install the clang-cl fallback toolchain.

.EXAMPLE
  pwsh -NoProfile -File scripts/native/build-all.ps1
#>
[CmdletBinding()]
param(
    [switch]$SkipFetch,
    [switch]$SkipHeif,
    [switch]$SkipHighBitDepth,
    [switch]$Clean,
    [switch]$WithLLVM
)

$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/common.ps1"

$log = Start-DoLog 'build-all'
Write-DoStep "build-all: root=$DoRoot"

$pwshExe = (Get-Process -Id $PID).Path
if (-not $pwshExe) { $pwshExe = 'pwsh' }

$steps = [System.Collections.Generic.List[object]]::new()

function Invoke-Step {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][string]$Script,
        [string[]]$ScriptArgs = @(),
        [switch]$Skip,
        [string]$SkipReason
    )
    if ($Skip) {
        Write-DoStep "SKIP $Name ($SkipReason)"
        $steps.Add([ordered]@{ step = $Name; status = 'skipped'; reason = $SkipReason })
        return
    }
    Write-Host ''
    Write-DoStep "==== $Name ===="
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $full = Join-Path $DoRoot $Script
    & $pwshExe -NoProfile -ExecutionPolicy Bypass -File $full @ScriptArgs
    if ($LASTEXITCODE -ne 0) {
        $steps.Add([ordered]@{ step = $Name; status = 'failed'; seconds = [int]$sw.Elapsed.TotalSeconds })
        Set-DoJsonAtomic (Join-Path $DoLogs 'build-all.json') $steps
        throw "$Name failed (exit $LASTEXITCODE). See target/native-logs/."
    }
    $sw.Stop()
    Write-DoStep "==== $Name ok in $([int]$sw.Elapsed.TotalSeconds)s ===="
    $steps.Add([ordered]@{ step = $Name; status = 'ok'; seconds = [int]$sw.Elapsed.TotalSeconds })
}

Invoke-Step -Name 'fetch-native (prebuilt bundles)' -Script 'scripts/fetch-native.ps1' `
    -Skip:$SkipFetch -SkipReason '-SkipFetch'

$bootArgs = @()
if ($WithLLVM) { $bootArgs += '-WithLLVM' }
Invoke-Step -Name 'bootstrap-tools' -Script 'scripts/native/bootstrap-tools.ps1' -ScriptArgs $bootArgs

$jpegliArgs = @()
if ($Clean) { $jpegliArgs += '-Clean' }
Invoke-Step -Name 'build-jpegli' -Script 'scripts/native/build-jpegli.ps1' -ScriptArgs $jpegliArgs

$heifArgs = @()
if ($Clean) { $heifArgs += '-Clean' }
if ($SkipHighBitDepth) { $heifArgs += '-SkipHighBitDepth' }
Invoke-Step -Name 'build-heif' -Script 'scripts/native/build-heif.ps1' -ScriptArgs $heifArgs `
    -Skip:$SkipHeif -SkipReason '-SkipHeif'

Set-DoJsonAtomic (Join-Path $DoLogs 'build-all.json') $steps

Write-Host ''
Write-Host 'build-all summary:' -ForegroundColor Green
foreach ($s in $steps) {
    $extra = if ($s.status -eq 'ok') { "$($s.seconds)s" } else { $s.reason }
    Write-Host ("  {0,-34} {1,-8} {2}" -f $s.step, $s.status, $extra)
}
Write-Host ''
Write-Host 'Helper executables in native/win-x64/bin:' -ForegroundColor Green
Get-ChildItem $DoNativeBin -Filter *.exe | ForEach-Object {
    Write-Host ("  {0,-22} {1,10:N0} B" -f $_.Name, $_.Length)
}
Write-Host ''
Write-Host 'Next: docs/dev/native-deps.md has the status table; scripts/package-source.ps1 builds the source zip.'
