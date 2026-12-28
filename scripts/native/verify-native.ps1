<#
.SYNOPSIS
  Verify that the native tree on this machine is exactly what the manifests say it should be.

.DESCRIPTION
  Checks, in order:

    1. every downloaded archive in vendor/downloads that third_party/native-manifest.json or
       third_party/tools-manifest.json pins, against its recorded SHA-256;
    2. every `outputs[].sha256` recorded for a component we build from source, against the
       binary actually sitting in native/win-x64/bin;
    3. that native/dist contains every file the Tauri bundler is expected to ship (all the
       helper executables, the libvips DLL set, the vips modules directory and the licence
       tree), and that native/dist and native/win-x64/bin agree byte-for-byte;
    4. that each helper executable actually runs and reports the version we claim
       (skippable with -NoRun, e.g. on a machine without the right CPU features);
    5. that no helper executable imports a non-system DLL (they are all /MT static builds),
       using dumpbin when a Visual Studio environment is available.

  Exit code 0 means the tree matches the manifests. Any mismatch is printed with expected and
  actual values and makes the script exit 1. Nothing is downloaded, built or modified.

.PARAMETER NoRun
  Skip step 4 (executing the helpers).

.PARAMETER NoDumpbin
  Skip step 5 (needs Visual Studio Build Tools).

.PARAMETER RebuiltHelpers
  The Jpegli/HEIC helpers were compiled on this machine rather than taken from the recorded
  build. MSVC output is not byte-reproducible, so a hash difference is reported, not failed.

.PARAMETER Json
  Also write a machine-readable report to target/native-logs/verify-native.json.
#>
[CmdletBinding()]
param(
    [switch]$NoRun,
    [switch]$NoDumpbin,
    [switch]$RebuiltHelpers,
    [switch]$Json
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$NativeBin = Join-Path $Root 'native/win-x64/bin'
$Dist = Join-Path $Root 'native/dist'
$Downloads = Join-Path $Root 'vendor/downloads'
$Manifest = Get-Content (Join-Path $Root 'third_party/native-manifest.json') -Raw | ConvertFrom-Json
$Tools = Get-Content (Join-Path $Root 'third_party/tools-manifest.json') -Raw | ConvertFrom-Json

$checks = New-Object System.Collections.ArrayList
$fail = 0

function Add-Check {
    param([string]$Group, [string]$Name, [string]$Status, [string]$Detail = '')
    [void]$checks.Add([ordered]@{ group = $Group; name = $Name; status = $Status; detail = $Detail })
    $colour = switch ($Status) { 'ok' { 'Green' } 'skip' { 'DarkGray' } default { 'Red' } }
    Write-Host ("  {0,-8} {1,-34} {2}" -f $Status, $Name, $Detail) -ForegroundColor $colour
    if ($Status -eq 'FAIL') { $script:fail++ }
}

function Get-Sha([string]$Path) { (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant() }

# ---------------------------------------------------------------- 1. archives

Write-Host 'archives (vendor/downloads)' -ForegroundColor Cyan
$archives = @()
$archives += [pscustomobject]@{ file = '7zr.exe'; sha256 = $Manifest.tools.'7zr'.sha256 }
foreach ($c in $Manifest.windows_x64) { $archives += [pscustomobject]@{ file = $c.file; sha256 = $c.sha256 } }
foreach ($t in $Tools.tools) { $archives += [pscustomobject]@{ file = $t.file; sha256 = $t.sha256 } }
foreach ($a in $archives) {
    $p = Join-Path $Downloads $a.file
    if (-not (Test-Path $p)) {
        # Not an error: bootstrap-tools only downloads what a build needs (LLVM is opt-in) and
        # a clean checkout has no downloads at all.
        Add-Check 'archives' $a.file 'skip' 'not downloaded on this machine'
        continue
    }
    $have = Get-Sha $p
    if ($have -eq $a.sha256.ToLowerInvariant()) { Add-Check 'archives' $a.file 'ok' $have }
    else { Add-Check 'archives' $a.file 'FAIL' "expected $($a.sha256), got $have" }
}

# ---------------------------------------------------------------- 2. built-from-source outputs

Write-Host 'built-from-source outputs' -ForegroundColor Cyan
$anyOutputs = $false
foreach ($b in $Manifest.built_from_source) {
    foreach ($o in @($b.outputs)) {
        if (-not $o) { continue }
        $anyOutputs = $true
        $p = Join-Path $Root $o.file
        if (-not (Test-Path $p)) { Add-Check 'built' $o.file 'FAIL' 'file missing - run scripts/native/build-all.ps1'; continue }
        if (-not $o.sha256) { Add-Check 'built' $o.file 'FAIL' 'manifest records no sha256 (build not verified here)'; continue }
        $have = Get-Sha $p
        if ($have -eq $o.sha256.ToLowerInvariant()) { Add-Check 'built' $o.file 'ok' "$($b.id) $($b.ref)" }
        elseif ($RebuiltHelpers) { Add-Check 'built' $o.file 'skip' "rebuilt here: $have" }
        else { Add-Check 'built' $o.file 'FAIL' "expected $($o.sha256), got $have" }
    }
}
if (-not $anyOutputs) { Add-Check 'built' '(none)' 'FAIL' 'no built_from_source component records an output hash' }

# ---------------------------------------------------------------- 3. runtime payload

Write-Host 'runtime payload (native/dist)' -ForegroundColor Cyan
$requiredExe = @(
    'cjxl.exe', 'djxl.exe', 'jxlinfo.exe', 'ssimulacra2.exe', 'butteraugli_main.exe',
    'avifenc.exe', 'avifdec.exe',
    'cjpegli.exe', 'djpegli.exe',
    'heif-enc.exe', 'heif-dec.exe', 'heif-info.exe'
)
$requiredOther = @('libvips-42.dll', 'libglib-2.0-0.dll', 'libgobject-2.0-0.dll', 'liblcms2-2.dll', 'libjxl.dll')
foreach ($f in ($requiredExe + $requiredOther)) {
    $d = Join-Path $Dist $f
    $b = Join-Path $NativeBin $f
    if (-not (Test-Path $d)) { Add-Check 'dist' $f 'FAIL' 'missing from native/dist - run scripts/fetch-native.ps1'; continue }
    if (-not (Test-Path $b)) { Add-Check 'dist' $f 'FAIL' 'missing from native/win-x64/bin'; continue }
    if ((Get-Sha $d) -ne (Get-Sha $b)) { Add-Check 'dist' $f 'FAIL' 'native/dist copy differs from native/win-x64/bin'; continue }
    Add-Check 'dist' $f 'ok' ''
}
$modules = Join-Path $Dist 'vips-modules-8.18'
if (Test-Path $modules) {
    Add-Check 'dist' 'vips-modules-8.18/' 'ok' ("$((Get-ChildItem $modules -Filter *.dll).Count) modules")
} else {
    Add-Check 'dist' 'vips-modules-8.18/' 'FAIL' 'missing: libvips will silently lose magickload/openslide/etc.'
}
foreach ($lic in @('licenses/libvips-bundle-LICENSE.txt', 'licenses/libvips-bundle-versions.json',
        'licenses/heic/x265/COPYING', 'licenses/heic/libheif/COPYING', 'licenses/heic/libde265/COPYING',
        'licenses/jpegli/LICENSE', 'licenses/libjxl-tools/LICENSE.libjxl')) {
    if (Test-Path (Join-Path $Dist $lic)) { Add-Check 'dist' $lic 'ok' '' }
    else { Add-Check 'dist' $lic 'FAIL' 'licence text missing from the shipped payload' }
}
$dllCount = (Get-ChildItem $Dist -Filter *.dll).Count
Add-Check 'dist' '(dll count)' 'ok' "$dllCount DLLs in native/dist"

# ---------------------------------------------------------------- 4. run the helpers

if ($NoRun) {
    Add-Check 'run' '(all)' 'skip' '-NoRun'
} else {
    Write-Host 'helper identity' -ForegroundColor Cyan
    $probes = @(
        @{ exe = 'heif-enc.exe'; args = @('--version'); expect = '1\.23\.4' },
        @{ exe = 'heif-dec.exe'; args = @('--version'); expect = '1\.23\.4' },
        @{ exe = 'heif-info.exe'; args = @('--version'); expect = '1\.23\.4' },
        @{ exe = 'heif-enc.exe'; args = @('--list-encoders'); expect = 'x265 HEVC encoder \(4\.1\)' },
        @{ exe = 'heif-dec.exe'; args = @('--list-decoders'); expect = 'libde265 HEVC decoder, version 1\.1\.2' },
        # cjpegli/djpegli have no --version flag (verified 2026-09-07); the usage banner and the
        # distance flag are what identify a working Jpegli build.
        @{ exe = 'cjpegli.exe'; args = @('-h'); expect = 'Max\. butteraugli distance' },
        @{ exe = 'djpegli.exe'; args = @('-h'); expect = 'bitdepth' },
        @{ exe = 'cjxl.exe'; args = @('--version'); expect = 'v0\.12\.0' },
        @{ exe = 'djxl.exe'; args = @('--version'); expect = 'v0\.12\.0' },
        @{ exe = 'avifenc.exe'; args = @('--version'); expect = 'Version: 1\.4\.2' },
        @{ exe = 'avifdec.exe'; args = @('--version'); expect = 'Version: 1\.4\.2' },
        @{ exe = 'ssimulacra2.exe'; args = @(); expect = 'Usage|ssimulacra2' }
    )
    foreach ($p in $probes) {
        $exe = Join-Path $NativeBin $p.exe
        if (-not (Test-Path $exe)) { Add-Check 'run' "$($p.exe) $($p.args -join ' ')" 'FAIL' 'missing'; continue }
        $out = (& $exe @($p.args) 2>&1 | Out-String)
        if ($out -match $p.expect) {
            $line = (($out -split "`n") | Where-Object { $_ -match $p.expect } | Select-Object -First 1).Trim()
            Add-Check 'run' "$($p.exe) $($p.args -join ' ')" 'ok' $line
        } else {
            Add-Check 'run' "$($p.exe) $($p.args -join ' ')" 'FAIL' "output did not match /$($p.expect)/"
        }
    }
}

# ---------------------------------------------------------------- 5. static linkage

if ($NoDumpbin) {
    Add-Check 'dumpbin' '(all)' 'skip' '-NoDumpbin'
} else {
    Write-Host 'helper linkage (dumpbin /dependents)' -ForegroundColor Cyan
    try {
        . (Join-Path $PSScriptRoot 'common.ps1')
        Enter-DoMsvcEnv
        foreach ($n in @('heif-enc.exe', 'heif-dec.exe', 'heif-info.exe', 'cjpegli.exe', 'djpegli.exe')) {
            $p = Join-Path $NativeBin $n
            if (-not (Test-Path $p)) { Add-Check 'dumpbin' $n 'FAIL' 'missing'; continue }
            try {
                $deps = Test-DoStaticLink $p
                Add-Check 'dumpbin' $n 'ok' ($deps -join ', ')
            } catch {
                Add-Check 'dumpbin' $n 'FAIL' $_.Exception.Message
            }
        }
    } catch {
        Add-Check 'dumpbin' '(all)' 'skip' "no Visual Studio environment: $($_.Exception.Message)"
    }
}

# ---------------------------------------------------------------- report

$okCount = @($checks | Where-Object { $_.status -eq 'ok' }).Count
$skipCount = @($checks | Where-Object { $_.status -eq 'skip' }).Count
Write-Host ''
Write-Host ("ok {0}   skipped {1}   FAILED {2}" -f $okCount, $skipCount, $fail) `
    -ForegroundColor $(if ($fail -gt 0) { 'Red' } else { 'Green' })

if ($Json) {
    $logs = Join-Path $Root 'target/native-logs'
    New-Item -ItemType Directory -Force $logs | Out-Null
    $report = [ordered]@{
        generated = (Get-Date -Format o)
        ok        = $okCount; skipped = $skipCount; failed = $fail
        checks    = $checks
    }
    $j = ($report | ConvertTo-Json -Depth 8) -replace "`r`n", "`n"
    [System.IO.File]::WriteAllText((Join-Path $logs 'verify-native.json'), $j + "`n",
        (New-Object System.Text.UTF8Encoding($false)))
    Write-Host "report: target/native-logs/verify-native.json"
}

if ($fail -gt 0) { exit 1 }
