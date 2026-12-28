<#
.SYNOPSIS
  Shared helpers for the Workstream E native helper builds. Dot-source, do not execute.

.DESCRIPTION
  . "$PSScriptRoot/common.ps1"

  Provides:
    $DoRoot                 repository root (absolute)
    $DoTools                <root>/tools          portable toolchain (gitignored)
    $DoDownloads            <root>/vendor/downloads
    $DoBuild                <root>/target/native-build     scratch build trees
    $DoLogs                 <root>/target/native-logs      every build/verify log
    $DoNativeBin            <root>/native/win-x64/bin      install destination
    $DoNativeLic            <root>/native/win-x64/licenses

    Start-DoLog             start a transcript-style log file for a script run
    Write-DoStep            timestamped step header (also to the log)
    Get-DoSha256            lowercase SHA-256 of a file
    Get-DoVerifiedDownload  download-once + verify SHA-256 (idempotent)
    Expand-DoArchive        zip / tar.gz / tar.xz extraction using bsdtar or a pinned 7zr
    Enter-DoMsvcEnv         locate MSVC with vswhere, run vcvars64.bat, import env into
                            this PowerShell session (idempotent, cached per session)
    Add-DoToolPath          prepend tools/*/bin to PATH (idempotent)
    Invoke-DoGitCheckout    clone-or-fetch a repo and hard-check out an exact commit SHA
    Test-DoStaticLink       dumpbin /dependents allow-list check for /MT-built exes
    Set-DoJsonAtomic        write JSON to disk with stable formatting

  All of these are safe to call repeatedly; nothing is re-downloaded or re-cloned when the
  expected state is already present.
#>

Set-StrictMode -Version Latest

$script:CommonDir = $PSScriptRoot
$DoRoot = (Resolve-Path (Join-Path $script:CommonDir '../..')).Path
$DoTools = Join-Path $DoRoot 'tools'
$DoDownloads = Join-Path $DoRoot 'vendor/downloads'
$DoBuild = Join-Path $DoRoot 'target/native-build'
$DoLogs = Join-Path $DoRoot 'target/native-logs'
$DoNativeBin = Join-Path $DoRoot 'native/win-x64/bin'
$DoNativeLic = Join-Path $DoRoot 'native/win-x64/licenses'
$DoSrcArchiveDir = Join-Path $DoRoot 'third_party/native-sources'

foreach ($d in @($DoTools, $DoDownloads, $DoBuild, $DoLogs)) {
    if (-not (Test-Path $d)) { New-Item -ItemType Directory -Force $d | Out-Null }
}

# ---------------------------------------------------------------- logging

$script:DoLogFile = $null

function Start-DoLog {
    param([Parameter(Mandatory)][string]$Name)
    if (-not (Test-Path $DoLogs)) { New-Item -ItemType Directory -Force $DoLogs | Out-Null }
    $script:DoLogFile = Join-Path $DoLogs "$Name.log"
    "=== $Name === $(Get-Date -Format o) ===" | Set-Content -Encoding utf8 $script:DoLogFile
    return $script:DoLogFile
}

function Write-DoLog {
    param([Parameter(ValueFromPipeline = $true)][AllowEmptyString()][string]$Line)
    process {
        if ($script:DoLogFile) { Add-Content -Encoding utf8 -Path $script:DoLogFile -Value $Line }
    }
}

function Write-DoStep {
    param([Parameter(Mandatory)][string]$Message)
    $line = "[{0}] {1}" -f (Get-Date -Format 'HH:mm:ss'), $Message
    Write-Host $line -ForegroundColor Cyan
    Write-DoLog $line
}

function Write-DoWarn {
    param([Parameter(Mandatory)][string]$Message)
    Write-Warning $Message
    Write-DoLog "WARNING: $Message"
}

<#
Run an external program, tee stdout+stderr to the run log and to a per-command log,
and throw on non-zero exit. Returns the captured output as a string array.
#>
function Invoke-DoExe {
    param(
        [Parameter(Mandatory)][string]$FilePath,
        [string[]]$Arguments = @(),
        [string]$WorkingDirectory,
        [string]$LogName,
        [switch]$AllowFailure
    )
    $shown = "$FilePath $($Arguments -join ' ')"
    Write-DoLog "+ $shown"
    Write-Host "  + $shown" -ForegroundColor DarkGray
    $prev = $null
    if ($WorkingDirectory) { $prev = (Get-Location).Path; Set-Location $WorkingDirectory }
    try {
        $out = & $FilePath @Arguments 2>&1 | ForEach-Object { $_.ToString() }
        $code = $LASTEXITCODE
    } finally {
        if ($prev) { Set-Location $prev }
    }
    if ($null -eq $out) { $out = @() }
    $out | Write-DoLog
    if ($LogName) {
        $f = Join-Path $DoLogs "$LogName.log"
        @("+ $shown") + $out | Set-Content -Encoding utf8 $f
    }
    if ($code -ne 0 -and -not $AllowFailure) {
        $tail = ($out | Select-Object -Last 40) -join "`n"
        throw "Command failed (exit $code): $shown`n--- last 40 lines ---`n$tail"
    }
    return @{ ExitCode = $code; Output = $out }
}

# ---------------------------------------------------------------- hashing / download

function Get-DoSha256 {
    param([Parameter(Mandatory)][string]$Path)
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Get-DoVerifiedDownload {
    param(
        [Parameter(Mandatory)][string]$Url,
        [Parameter(Mandatory)][string]$FileName,
        [string]$Sha256,
        [switch]$RecordOnly   # no expected hash yet: download and report the computed hash
    )
    $dest = Join-Path $DoDownloads $FileName
    if (Test-Path $dest) {
        if ($Sha256) {
            $have = Get-DoSha256 $dest
            if ($have -eq $Sha256.ToLowerInvariant()) {
                Write-DoLog "cached (hash ok): $FileName"
                return $dest
            }
            Write-DoWarn "cached $FileName has hash $have, expected $Sha256 - re-downloading"
            Remove-Item -Force $dest
        } else {
            return $dest
        }
    }
    Write-DoStep "Downloading $FileName"
    $tmp = "$dest.part"
    if (Test-Path $tmp) { Remove-Item -Force $tmp }
    $oldPref = $ProgressPreference
    $ProgressPreference = 'SilentlyContinue'
    try {
        Invoke-WebRequest -Uri $Url -OutFile $tmp -UseBasicParsing -MaximumRedirection 10
    } finally {
        $ProgressPreference = $oldPref
    }
    Move-Item -Force $tmp $dest
    $actual = Get-DoSha256 $dest
    if ($Sha256) {
        if ($actual -ne $Sha256.ToLowerInvariant()) {
            Remove-Item -Force $dest
            throw "SHA-256 mismatch for $FileName`n  url      $Url`n  expected $Sha256`n  actual   $actual"
        }
        Write-DoLog "sha256 ok: $FileName $actual"
    } elseif ($RecordOnly) {
        Write-Host "  sha256($FileName) = $actual" -ForegroundColor Yellow
        Write-DoLog "sha256 recorded: $FileName $actual"
    }
    return $dest
}

function Get-Do7zr {
    # Pinned 7-Zip console extractor already recorded in third_party/native-manifest.json.
    $mf = Get-Content (Join-Path $DoRoot 'third_party/native-manifest.json') -Raw | ConvertFrom-Json
    return Get-DoVerifiedDownload $mf.tools.'7zr'.url '7zr.exe' $mf.tools.'7zr'.sha256
}

function Expand-DoArchive {
    param(
        [Parameter(Mandatory)][string]$Archive,
        [Parameter(Mandatory)][string]$Destination,
        [switch]$Force
    )
    if ((Test-Path $Destination) -and $Force) { Remove-Item -Recurse -Force $Destination }
    if (Test-Path $Destination) { return $Destination }
    New-Item -ItemType Directory -Force $Destination | Out-Null
    $tar = Join-Path $env:SystemRoot 'System32/tar.exe'
    switch -Regex ($Archive) {
        '\.tar\.xz$|\.tar\.gz$|\.tgz$|\.zip$' {
            # bsdtar (shipped with Windows 10 1803+) reads zip, tar.gz and tar.xz.
            Invoke-DoExe $tar @('-xf', $Archive, '-C', $Destination) | Out-Null
        }
        '\.7z$' {
            $z = Get-Do7zr
            Invoke-DoExe $z @('x', '-y', "-o$Destination", $Archive) | Out-Null
        }
        default { throw "Expand-DoArchive: unsupported archive $Archive" }
    }
    return $Destination
}

# ---------------------------------------------------------------- MSVC environment

$script:DoMsvcEntered = $false

function Get-DoVsWhere {
    $candidates = @(
        (Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'),
        (Join-Path $env:ProgramFiles 'Microsoft Visual Studio/Installer/vswhere.exe')
    )
    foreach ($c in $candidates) { if (Test-Path $c) { return $c } }
    throw "vswhere.exe not found. Install Visual Studio 2019+ Build Tools with the C++ workload."
}

<#
Locate the newest MSVC install with the x64 C++ tools, run vcvars64.bat in a child cmd,
and import the resulting environment into this session. Idempotent per session.
#>
function Enter-DoMsvcEnv {
    param([switch]$Force)
    if ($script:DoMsvcEntered -and -not $Force) { return }

    $vswhere = Get-DoVsWhere
    $installPath = (& $vswhere -latest -products * `
            -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
            -property installationPath) | Select-Object -First 1
    if (-not $installPath) {
        throw "vswhere found no VS install with Microsoft.VisualStudio.Component.VC.Tools.x86.x64."
    }
    $vcvars = Join-Path $installPath 'VC/Auxiliary/Build/vcvars64.bat'
    if (-not (Test-Path $vcvars)) { throw "vcvars64.bat missing at $vcvars" }
    Write-DoStep "MSVC: $installPath"
    Write-DoLog "vcvars64: $vcvars"

    # `set` after vcvars64, parsed back in. -vcvars_ver is deliberately not pinned: we take
    # whatever the installed toolset is and record its cl.exe banner in the log.
    $marker = '___DO_ENV___'
    $cmd = "`"$vcvars`" >nul 2>&1 && echo $marker && set"
    $lines = & "$env:ComSpec" /s /c $cmd 2>&1
    $seen = $false
    $imported = 0
    foreach ($l in $lines) {
        $t = $l.ToString()
        if (-not $seen) { if ($t.Trim() -eq $marker) { $seen = $true }; continue }
        $i = $t.IndexOf('=')
        if ($i -lt 1) { continue }
        $k = $t.Substring(0, $i)
        $v = $t.Substring($i + 1)
        Set-Item -Path "Env:$k" -Value $v
        $imported++
    }
    if (-not $seen -or $imported -lt 10) {
        throw "vcvars64.bat did not produce an environment (imported $imported vars). Output:`n$($lines -join "`n")"
    }
    Write-DoLog "imported $imported environment variables from vcvars64.bat"

    foreach ($exe in @('cl.exe', 'link.exe', 'lib.exe', 'dumpbin.exe')) {
        $found = Get-Command $exe -ErrorAction SilentlyContinue
        if (-not $found) { throw "$exe not on PATH after vcvars64.bat" }
        Write-DoLog "  $exe -> $($found.Source)"
    }
    $banner = (& cl.exe 2>&1 | Select-Object -First 2) -join ' '
    Write-DoStep "cl.exe: $($banner.Trim())"
    # cl.exe appends _CL_ to every command line. /d1trimfile drops the build folder from
    # __FILE__, which assert() would otherwise ship inside the helper executables.
    $env:_CL_ = "/d1trimfile:`"$DoBuild\\`" $env:_CL_".Trim()
    $script:DoMsvcEntered = $true
}

function Add-DoToolPath {
    param([string[]]$Names = @('cmake', 'ninja', 'nasm'))
    foreach ($n in $Names) {
        $bin = Join-Path $DoTools "$n/bin"
        if (-not (Test-Path $bin)) {
            throw "tools/$n/bin missing. Run scripts/native/bootstrap-tools.ps1 first."
        }
        $bin = (Resolve-Path $bin).Path
        if (($env:PATH -split ';') -notcontains $bin) { $env:PATH = "$bin;$env:PATH" }
    }
}

# ---------------------------------------------------------------- git

<#
Clone (or reuse) $Url into $Dir and check out exactly $Commit. Verifies HEAD afterwards.
Idempotent: a repo already at $Commit with a clean tree is left untouched.
#>
function Invoke-DoGitCheckout {
    param(
        [Parameter(Mandatory)][string]$Url,
        [Parameter(Mandatory)][string]$Dir,
        [Parameter(Mandatory)][string]$Commit,
        [string[]]$Submodules = @(),
        [switch]$AllSubmodules
    )
    $git = (Get-Command git).Source
    if (Test-Path (Join-Path $Dir '.git')) {
        $head = (& $git -C $Dir rev-parse HEAD 2>$null)
        if ($LASTEXITCODE -eq 0 -and $head -and $head.Trim() -eq $Commit) {
            Write-DoStep "git: $Dir already at $Commit"
        } else {
            Write-DoStep "git: fetching $Commit into existing $Dir"
            Invoke-DoExe $git @('-C', $Dir, 'fetch', '--tags', '--force', 'origin') | Out-Null
            Invoke-DoExe $git @('-C', $Dir, 'checkout', '--force', $Commit) | Out-Null
        }
    } else {
        Write-DoStep "git: cloning $Url"
        New-Item -ItemType Directory -Force (Split-Path -Parent $Dir) | Out-Null
        Invoke-DoExe $git @('clone', '--no-checkout', $Url, $Dir) | Out-Null
        Invoke-DoExe $git @('-C', $Dir, 'checkout', '--force', $Commit) | Out-Null
    }
    $head = (& $git -C $Dir rev-parse HEAD).Trim()
    if ($head -ne $Commit) { throw "git checkout verification failed in $Dir : HEAD=$head expected=$Commit" }
    Write-DoLog "HEAD($Dir) = $head"

    if ($AllSubmodules) {
        Invoke-DoExe $git @('-C', $Dir, 'submodule', 'update', '--init', '--recursive', '--depth', '1') | Out-Null
    } elseif ($Submodules.Count -gt 0) {
        $args = @('-C', $Dir, 'submodule', 'update', '--init', '--recursive', '--depth', '1') + $Submodules
        Invoke-DoExe $git $args | Out-Null
    }
    return $head
}

<#
Apply repo-local patches (third_party/patches/*.patch) to a checked-out source tree.
Idempotent: a patch that already applies in reverse is treated as applied and skipped.
#>
function Invoke-DoApplyPatches {
    param(
        [Parameter(Mandatory)][string]$Dir,
        [string[]]$Patches = @()
    )
    foreach ($rel in $Patches) {
        $p = Join-Path $DoRoot $rel
        if (-not (Test-Path $p)) { throw "patch not found: $p" }
        & git -C $Dir apply --reverse --check --whitespace=nowarn $p 2>$null
        if ($LASTEXITCODE -eq 0) {
            Write-DoStep "patch already applied: $rel"
            continue
        }
        Write-DoStep "applying patch: $rel"
        Invoke-DoExe (Get-Command git).Source @('-C', $Dir, 'apply', '--whitespace=nowarn', $p) | Out-Null
    }
}

function Get-DoGitCommitDate {
    param([Parameter(Mandatory)][string]$Dir, [string]$Commit = 'HEAD')
    return (& git -C $Dir show -s --format=%cI $Commit).Trim()
}

# ---------------------------------------------------------------- static-link verification

# DLLs an /MT (static CRT) console tool may legitimately import on Windows 10/11.
$script:DoAllowedSystemDlls = @(
    'kernel32.dll', 'kernelbase.dll', 'user32.dll', 'advapi32.dll', 'shell32.dll', 'shlwapi.dll',
    'ole32.dll', 'oleaut32.dll', 'ws2_32.dll', 'bcrypt.dll', 'crypt32.dll', 'ntdll.dll',
    'rpcrt4.dll', 'gdi32.dll', 'comdlg32.dll', 'version.dll', 'winmm.dll', 'psapi.dll',
    'dbghelp.dll', 'userenv.dll', 'secur32.dll', 'iphlpapi.dll', 'setupapi.dll',
    'powrprof.dll', 'pdh.dll', 'ntoskrnl.exe', 'msvcrt.dll'
)

<#
Run dumpbin /dependents on an image and assert every import is either a Windows system DLL
or explicitly allowed. Any VCRUNTIME*/MSVCP*/api-ms-win-crt-* import means the CRT is
dynamic, i.e. /MT did not take effect. Returns the list of imported DLLs.
#>
function Test-DoStaticLink {
    param(
        [Parameter(Mandatory)][string]$Path,
        [string[]]$AlsoAllow = @(),
        [switch]$AllowFailure
    )
    Enter-DoMsvcEnv
    if (-not (Test-Path $Path)) { throw "Test-DoStaticLink: $Path does not exist" }
    $r = Invoke-DoExe 'dumpbin.exe' @('/nologo', '/dependents', $Path)
    $deps = @()
    $in = $false
    foreach ($l in $r.Output) {
        $t = $l.ToString().Trim()
        if ($t -match '^Image has the following dependencies') { $in = $true; continue }
        if ($in) {
            if ($t -eq '') { if ($deps.Count -gt 0) { break } else { continue } }
            if ($t -match '^Summary') { break }
            if ($t -match '^[A-Za-z0-9_.+\-]+\.(dll|DLL)$') { $deps += $t.ToLowerInvariant() }
        }
    }
    $allowed = @($script:DoAllowedSystemDlls) + @($AlsoAllow | ForEach-Object { $_.ToLowerInvariant() })
    $bad = @($deps | Where-Object { $allowed -notcontains $_ })
    $crt = @($deps | Where-Object { $_ -match '^(vcruntime|msvcp|msvcr|concrt|api-ms-win-crt)' })
    $name = Split-Path -Leaf $Path
    Write-DoLog "dependents($name): $($deps -join ', ')"
    if ($crt.Count -gt 0) {
        $msg = "$name imports a DYNAMIC CRT ($($crt -join ', ')) - /MT did not take effect"
        if ($AllowFailure) { Write-DoWarn $msg } else { throw $msg }
    }
    if ($bad.Count -gt 0) {
        $msg = "$name imports non-system DLLs: $($bad -join ', ')"
        if ($AllowFailure) { Write-DoWarn $msg } else { throw $msg }
    }
    Write-Host "  dumpbin /dependents $name -> $($deps -join ', ')" -ForegroundColor Green
    return $deps
}

# ---------------------------------------------------------------- json

function Set-DoJsonAtomic {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)]$Object,
        [int]$Depth = 32
    )
    $json = $Object | ConvertTo-Json -Depth $Depth
    # ConvertTo-Json emits CRLF on Windows PowerShell; normalise to LF for the repo.
    $json = ($json -replace "`r`n", "`n")
    if (-not $json.EndsWith("`n")) { $json += "`n" }
    $tmp = "$Path.tmp"
    [System.IO.File]::WriteAllText($tmp, $json, (New-Object System.Text.UTF8Encoding($false)))
    Move-Item -Force $tmp $Path
}
