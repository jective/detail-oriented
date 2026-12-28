<#
.SYNOPSIS
  Verify that a built DetailOriented Pro bundle is self-contained: no development-machine
  paths, no missing DLLs, every declared native helper present and runnable.

.DESCRIPTION
  A Windows bundle usually "works" on the machine that built it even when it is broken,
  because the build tree, the Rust toolchain and the VC runtime are all on PATH. This script
  checks the things that only fail on someone else's computer:

    1. LAYOUT      the installed tree contains DetailOriented Pro.exe, the do-worker sidecar
                   and the whole native/ payload (libvips DLL set, vips modules, every helper
                   executable, licence texts).
    2. PATHS       no file in the bundle contains the absolute path of this repository, the
                   build user's home directory, the Rust target directory, the vendor/ or
                   tools/ directories, or a pnpm store path. A hit means a binary or config
                   will look for something that does not exist on a clean machine.
    3. DEPENDENTS  `dumpbin /dependents` on every .exe and .dll in the bundle; every import
                   must resolve to a Windows system DLL, to another file inside the bundle,
                   or to the WebView2 loader. An unresolved import is what produces the
                   "the code execution cannot proceed because X.dll was not found" dialog.
    4. HELPERS     each helper executable runs from the bundle and reports its expected
                   version - proving it does not depend on the development tree.
    5. CRT         nothing imports a debug CRT (`*d.dll`, `ucrtbased.dll`), which would need
                   a Visual Studio installation on the user's machine.

  It does NOT install anything and does not need administrator rights. Point it either at an
  extracted installation directory or at the unpacked payload of an MSI.

.PARAMETER Path
  The directory to check. Defaults to the Tauri release output
  (src-tauri/target/release) if that exists, otherwise target/release.

.PARAMETER Msi
  Path to an .msi. It is expanded with `msiexec /a` into a temporary directory and that
  directory is checked instead. Requires no elevation (administrative install).

.PARAMETER NoRun
  Skip step 4.

.PARAMETER Json
  Write target/release-artifacts/smoke-check.json in addition to the console report.
#>
[CmdletBinding()]
param(
    [string]$Path,
    [string]$Msi,
    [switch]$NoRun,
    [switch]$Json
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)

$checks = New-Object System.Collections.ArrayList
$fail = 0
function Add-Check {
    param([string]$Group, [string]$Name, [string]$Status, [string]$Detail = '')
    [void]$checks.Add([ordered]@{ group = $Group; name = $Name; status = $Status; detail = $Detail })
    $c = switch ($Status) { 'ok' { 'Green' } 'skip' { 'DarkGray' } 'warn' { 'Yellow' } default { 'Red' } }
    Write-Host ("  {0,-6} {1,-46} {2}" -f $Status, $Name, $Detail) -ForegroundColor $c
    if ($Status -eq 'FAIL') { $script:fail++ }
}

# ---------------------------------------------------------------- locate the bundle

if ($Msi) {
    if (-not (Test-Path $Msi)) { throw "no such MSI: $Msi" }
    $extract = Join-Path $Root 'target/release-artifacts/msi-payload'
    if (Test-Path $extract) { Remove-Item -Recurse -Force $extract }
    New-Item -ItemType Directory -Force $extract | Out-Null
    Write-Host "expanding $Msi (administrative install, no elevation, nothing registered)" -ForegroundColor Cyan
    $p = Start-Process msiexec.exe -ArgumentList @('/a', "`"$Msi`"", '/qn', "TARGETDIR=`"$extract`"") -Wait -PassThru
    if ($p.ExitCode -ne 0) { throw "msiexec /a failed with exit code $($p.ExitCode)" }
    $Path = $extract
}
if (-not $Path) {
    foreach ($c in @('src-tauri/target/release', 'target/release')) {
        $p = Join-Path $Root $c
        if ((Test-Path (Join-Path $p 'DetailOriented Pro.exe')) -or (Test-Path (Join-Path $p 'detail-oriented.exe'))) { $Path = $p; break }
    }
}
if (-not $Path -or -not (Test-Path $Path)) {
    throw "no bundle found. Build one (pwsh scripts/stage-sidecar.ps1; cargo tauri build) or pass -Path/-Msi."
}
$Path = (Resolve-Path $Path).Path
Write-Host "checking: $Path" -ForegroundColor Cyan
Write-Host ''

# ---------------------------------------------------------------- 1. layout

Write-Host '1. layout' -ForegroundColor Cyan
$appExe = Get-ChildItem $Path -Recurse -Filter '*.exe' -File |
Where-Object { $_.Name -like 'DetailOriented*' -or $_.Name -eq 'detail-oriented.exe' } | Select-Object -First 1
if ($appExe) { Add-Check 'layout' 'application executable' 'ok' $appExe.Name }
else { Add-Check 'layout' 'application executable' 'FAIL' 'no DetailOriented*.exe / detail-oriented.exe in the bundle' }

$worker = Get-ChildItem $Path -Recurse -Filter 'do-worker*.exe' -File | Select-Object -First 1
if ($worker) { Add-Check 'layout' 'do-worker sidecar' 'ok' $worker.Name }
else { Add-Check 'layout' 'do-worker sidecar' 'FAIL' 'missing: the app cannot process anything without it' }

$nativeDir = Get-ChildItem $Path -Recurse -Directory -Filter 'native' | Select-Object -First 1
if (-not $nativeDir) {
    Add-Check 'layout' 'native/ payload' 'FAIL' 'missing: tauri.conf.json bundle.resources did not ship native/dist'
} else {
    Add-Check 'layout' 'native/ payload' 'ok' $nativeDir.FullName.Substring($Path.Length).TrimStart('\')
    foreach ($f in @('libvips-42.dll', 'cjxl.exe', 'djxl.exe', 'ssimulacra2.exe', 'butteraugli_main.exe',
            'avifenc.exe', 'avifdec.exe', 'cjpegli.exe', 'djpegli.exe',
            'heif-enc.exe', 'heif-dec.exe', 'heif-info.exe')) {
        if (Test-Path (Join-Path $nativeDir.FullName $f)) { Add-Check 'layout' "native/$f" 'ok' '' }
        else { Add-Check 'layout' "native/$f" 'FAIL' 'missing from the shipped payload' }
    }
    if (Test-Path (Join-Path $nativeDir.FullName 'vips-modules-8.18')) {
        Add-Check 'layout' 'native/vips-modules-8.18/' 'ok' ''
    } else {
        Add-Check 'layout' 'native/vips-modules-8.18/' 'FAIL' 'libvips will silently lose loaders'
    }
    if (Test-Path (Join-Path $nativeDir.FullName 'licenses')) { Add-Check 'layout' 'native/licenses/' 'ok' '' }
    else { Add-Check 'layout' 'native/licenses/' 'FAIL' 'licence texts must ship with the binaries' }
}
$notices = Get-ChildItem $Path -Recurse -File -Filter 'THIRD-PARTY-NOTICES.md' | Select-Object -First 1
if ($notices) { Add-Check 'layout' 'THIRD-PARTY-NOTICES.md' 'ok' '' }
else { Add-Check 'layout' 'THIRD-PARTY-NOTICES.md' 'warn' 'not inside the bundle; it must at least ship alongside the installer' }

# ---------------------------------------------------------------- 2. development-machine paths

Write-Host '2. development-machine paths' -ForegroundColor Cyan
$needles = [ordered]@{
    'repository path'    = $Root
    'repo path (fwd)'    = ($Root -replace '\\', '/')
    'user profile'       = $env:USERPROFILE
    'cargo target dir'   = (Join-Path $Root 'target')
    'vendor downloads'   = (Join-Path $Root 'vendor')
    'portable toolchain' = (Join-Path $Root 'tools')
    'pnpm store'         = (Join-Path $Root 'node_modules')
}
$files = Get-ChildItem $Path -Recurse -File
$hits = @{}
# Any user's folder, not just the current one: the helpers may come from another machine.
$homePattern = '(?i)[A-Z]:[\\/]+Users[\\/]+[\w.\- ]+[\\/]'
$homes = @()
foreach ($f in $files) {
    # Read as Latin-1 so UTF-16 strings inside PE files are still found byte-wise, and search
    # for both the ASCII and the UTF-16LE encoding of each needle.
    $bytes = [System.IO.File]::ReadAllBytes($f.FullName)
    $ascii = [System.Text.Encoding]::GetEncoding(28591).GetString($bytes)
    foreach ($text in $ascii, $ascii.Replace("`0", '')) {
        $m = [regex]::Match($text, $homePattern)
        if ($m.Success) { $homes += "$($f.Name): $($m.Value)"; break }
    }
    foreach ($k in $needles.Keys) {
        $n = $needles[$k]
        if (-not $n) { continue }
        $wide = ($n.ToCharArray() -join "`0")
        if ($ascii.Contains($n) -or $ascii.Contains($wide)) {
            if (-not $hits.ContainsKey($k)) { $hits[$k] = @() }
            $hits[$k] += $f.FullName.Substring($Path.Length).TrimStart('\')
        }
    }
}
if ($homes.Count) { Add-Check 'paths' 'any user folder' 'FAIL' ($homes -join ', ') }
else { Add-Check 'paths' 'any user folder' 'ok' 'absent from every file in the bundle' }
foreach ($k in $needles.Keys) {
    if (-not $needles[$k]) { Add-Check 'paths' $k 'skip' 'not set'; continue }
    if ($hits.ContainsKey($k)) {
        Add-Check 'paths' $k 'FAIL' ("found in: " + (($hits[$k] | Select-Object -First 5) -join ', ') +
            $(if ($hits[$k].Count -gt 5) { " (+$($hits[$k].Count - 5) more)" } else { '' }))
    } else {
        Add-Check 'paths' $k 'ok' 'absent from every file in the bundle'
    }
}

# ---------------------------------------------------------------- 3. dependency walk

Write-Host '3. dependency walk (dumpbin /dependents)' -ForegroundColor Cyan
$dumpbin = $null
try {
    . (Join-Path $Root 'scripts/native/common.ps1')
    Enter-DoMsvcEnv
    $dumpbin = (Get-Command dumpbin.exe -ErrorAction Stop).Source
} catch {
    Add-Check 'dependents' '(all)' 'skip' "no Visual Studio environment: $($_.Exception.Message)"
}
if ($dumpbin) {
    # Everything the bundle itself provides, plus the DLLs Windows always has.
    $inBundle = @{}
    foreach ($f in ($files | Where-Object { $_.Extension -in '.dll', '.exe' })) {
        $inBundle[$f.Name.ToLowerInvariant()] = $true
    }
    $systemOk = @(
        'kernel32.dll', 'kernelbase.dll', 'ntdll.dll', 'user32.dll', 'gdi32.dll', 'gdiplus.dll',
        'advapi32.dll', 'shell32.dll', 'shlwapi.dll', 'ole32.dll', 'oleaut32.dll', 'combase.dll',
        'comdlg32.dll', 'comctl32.dll', 'ws2_32.dll', 'bcrypt.dll', 'bcryptprimitives.dll',
        'crypt32.dll', 'rpcrt4.dll', 'version.dll', 'winmm.dll', 'psapi.dll', 'userenv.dll',
        'secur32.dll', 'iphlpapi.dll', 'setupapi.dll', 'powrprof.dll', 'pdh.dll', 'dbghelp.dll',
        'dwmapi.dll', 'uxtheme.dll', 'imm32.dll', 'oleacc.dll', 'propsys.dll', 'dxgi.dll',
        'd3d11.dll', 'd2d1.dll', 'dwrite.dll', 'windowscodecs.dll', 'msimg32.dll', 'winspool.drv',
        'ntoskrnl.exe', 'msvcrt.dll', 'msvcp_win.dll', 'ucrtbase.dll',
        'api-ms-win-core-synch-l1-2-0.dll', 'wintrust.dll', 'winhttp.dll', 'urlmon.dll',
        'shcore.dll', 'ws2help.dll', 'dnsapi.dll', 'mswsock.dll', 'cfgmgr32.dll', 'wldap32.dll'
    )
    $images = $files | Where-Object { $_.Extension -in '.dll', '.exe' }
    $missingTotal = 0
    foreach ($img in $images) {
        $out = & $dumpbin /nologo /dependents $img.FullName 2>&1 | Out-String
        $deps = @()
        foreach ($line in ($out -split "`r?`n")) {
            $t = $line.Trim()
            if ($t -match '^[A-Za-z0-9_.+\-]+\.(dll|DLL)$') { $deps += $t.ToLowerInvariant() }
        }
        $missing = @($deps | Where-Object {
                -not $inBundle.ContainsKey($_) -and
                $systemOk -notcontains $_ -and
                $_ -notmatch '^api-ms-win-' -and
                $_ -notmatch '^ext-ms-win-' -and
                $_ -ne 'webview2loader.dll'
            })
        $debugCrt = @($deps | Where-Object { $_ -match '^(ucrtbased|vcruntime\d+d|msvcp\d+d|msvcr\d+d)\.dll$' })
        $rel = $img.FullName.Substring($Path.Length).TrimStart('\')
        if ($debugCrt.Count -gt 0) {
            Add-Check 'dependents' $rel 'FAIL' "debug CRT import: $($debugCrt -join ', ')"
        } elseif ($missing.Count -gt 0) {
            $missingTotal += $missing.Count
            Add-Check 'dependents' $rel 'FAIL' "unresolved: $($missing -join ', ')"
        }
    }
    Add-Check 'dependents' "($($images.Count) images walked)" $(if ($missingTotal -gt 0) { 'FAIL' } else { 'ok' }) `
        "$missingTotal unresolved imports"
}

# ---------------------------------------------------------------- 4. run the helpers from the bundle

if ($NoRun -or -not $nativeDir) {
    Add-Check 'run' '(all)' 'skip' $(if ($NoRun) { '-NoRun' } else { 'no native/ payload' })
} else {
    Write-Host '4. helpers run from the bundle' -ForegroundColor Cyan
    # Deliberately run with a minimal PATH: if a helper needs anything from the development
    # machine's PATH, it must fail here rather than on a user's computer.
    $savedPath = $env:PATH
    $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
    try {
        $probes = @(
            @{ exe = 'heif-enc.exe'; args = @('--list-encoders'); expect = 'x265 HEVC encoder \(4\.1\)' },
            @{ exe = 'heif-dec.exe'; args = @('--list-decoders'); expect = 'libde265 HEVC decoder' },
            @{ exe = 'cjpegli.exe'; args = @('-h'); expect = 'butteraugli distance' },
            @{ exe = 'cjxl.exe'; args = @('--version'); expect = 'v0\.12\.0' },
            @{ exe = 'avifenc.exe'; args = @('--version'); expect = 'Version: 1\.4\.2' },
            @{ exe = 'ssimulacra2.exe'; args = @(); expect = 'Usage|ssimulacra2' }
        )
        foreach ($p in $probes) {
            $exe = Join-Path $nativeDir.FullName $p.exe
            if (-not (Test-Path $exe)) { Add-Check 'run' $p.exe 'FAIL' 'missing'; continue }
            try {
                $o = (& $exe @($p.args) 2>&1 | Out-String)
            } catch {
                Add-Check 'run' $p.exe 'FAIL' "failed to start: $($_.Exception.Message)"; continue
            }
            if ($o -match $p.expect) { Add-Check 'run' $p.exe 'ok' 'runs with a minimal PATH' }
            else { Add-Check 'run' $p.exe 'FAIL' "unexpected output (looked for /$($p.expect)/)" }
        }
    } finally { $env:PATH = $savedPath }
}

# ---------------------------------------------------------------- report

$ok = @($checks | Where-Object { $_.status -eq 'ok' }).Count
$sk = @($checks | Where-Object { $_.status -eq 'skip' }).Count
$wn = @($checks | Where-Object { $_.status -eq 'warn' }).Count
Write-Host ''
Write-Host ("ok {0}   warn {1}   skipped {2}   FAILED {3}" -f $ok, $wn, $sk, $fail) `
    -ForegroundColor $(if ($fail -gt 0) { 'Red' } else { 'Green' })

if ($Json) {
    $dir = Join-Path $Root 'target/release-artifacts'
    New-Item -ItemType Directory -Force $dir | Out-Null
    $j = ([ordered]@{
            generated = (Get-Date -Format o); bundle = $Path
            ok = $ok; warn = $wn; skipped = $sk; failed = $fail; checks = $checks
        } | ConvertTo-Json -Depth 8) -replace "`r`n", "`n"
    [System.IO.File]::WriteAllText((Join-Path $dir 'smoke-check.json'), $j + "`n",
        (New-Object System.Text.UTF8Encoding($false)))
    Write-Host 'report: target/release-artifacts/smoke-check.json'
}

if ($fail -gt 0) { exit 1 }
# Otherwise the last helper run above (ssimulacra2 exits 1 on its usage text) sets the result.
exit 0
