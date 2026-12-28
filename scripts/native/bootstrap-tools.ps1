<#
.SYNOPSIS
  Install the pinned portable build toolchain into tools/ and enter the MSVC environment.

.DESCRIPTION
  Developer/CI prerequisite for building the native helper executables from source
  (jpegli, libheif+x265+libde265). End users never run this.

  Downloads exactly the releases pinned in third_party/tools-manifest.json, verifies each
  SHA-256, and lays them out as:

      tools/cmake/bin/cmake.exe
      tools/ninja/bin/ninja.exe
      tools/nasm/bin/nasm.exe
      tools/llvm/bin/clang-cl.exe        (only with -WithLLVM)

  MSVC is NOT downloaded. It is located with vswhere and entered by running vcvars64.bat in
  a child cmd and importing the resulting environment into the PowerShell session
  (see Enter-DoMsvcEnv in scripts/native/common.ps1).

  Idempotent and re-runnable: an archive already in vendor/downloads with the right hash is
  reused, and a tool whose probe executable already exists and reports the pinned version is
  left alone. Use -Force to reinstall.

  tools/ is gitignored on purpose: it is a machine-local toolchain, not a source artifact.

.PARAMETER WithLLVM
  Also install LLVM/clang-cl (901 MB download). Only needed if a component fails to build
  with MSVC; as of 2026-09-07 none does. See docs/dev/native-deps.md.

.PARAMETER Force
  Reinstall every tool even if it is already present.

.PARAMETER SkipMsvc
  Do not attempt to locate/enter MSVC (useful when only refreshing tools/).

.EXAMPLE
  pwsh -NoProfile -File scripts/native/bootstrap-tools.ps1
#>
[CmdletBinding()]
param(
    [switch]$WithLLVM,
    [switch]$Force,
    [switch]$SkipMsvc
)

$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/common.ps1"

$log = Start-DoLog 'bootstrap-tools'
Write-DoStep "bootstrap-tools: root=$DoRoot log=$log"

$manifest = Get-Content (Join-Path $DoRoot 'third_party/tools-manifest.json') -Raw | ConvertFrom-Json

function Install-DoTool {
    param([Parameter(Mandatory)]$Tool)

    $probe = Join-Path $DoRoot $Tool.probe
    $installTo = Join-Path $DoRoot $Tool.install_to

    if ((Test-Path $probe) -and -not $Force) {
        $v = Invoke-DoExe $probe @($Tool.probe_args) -AllowFailure
        $joined = ($v.Output -join ' ')
        if ($joined -match [regex]::Escape($Tool.version)) {
            Write-DoStep "$($Tool.id) $($Tool.version) already installed ($probe)"
            return $joined.Trim()
        }
        Write-DoWarn "$($Tool.id) at $probe does not report version $($Tool.version) -> reinstalling"
    }

    $archive = Get-DoVerifiedDownload $Tool.url $Tool.file $Tool.sha256

    $stage = Join-Path $DoBuild "tools-stage/$($Tool.id)"
    Expand-DoArchive -Archive $archive -Destination $stage -Force | Out-Null

    $src = $stage
    if ($Tool.strip_root) {
        $cand = Join-Path $stage $Tool.strip_root
        if (-not (Test-Path $cand)) {
            # Some archives use a differently-suffixed root; fall back to a single top dir.
            $tops = @(Get-ChildItem $stage -Directory)
            if ($tops.Count -eq 1) { $cand = $tops[0].FullName }
            else { throw "$($Tool.id): expected root '$($Tool.strip_root)' not found in $stage" }
        }
        $src = $cand
    }

    if (Test-Path $installTo) { Remove-Item -Recurse -Force $installTo }
    New-Item -ItemType Directory -Force $installTo | Out-Null
    Copy-Item -Recurse -Force (Join-Path $src '*') $installTo
    Remove-Item -Recurse -Force $stage

    if (-not (Test-Path $probe)) { throw "$($Tool.id): probe $probe missing after install" }
    $v = Invoke-DoExe $probe @($Tool.probe_args)
    $joined = ($v.Output -join ' ').Trim()
    if ($joined -notmatch [regex]::Escape($Tool.version)) {
        throw "$($Tool.id): installed binary reports '$joined', expected version $($Tool.version)"
    }
    Write-DoStep "$($Tool.id) installed: $joined"
    return $joined
}

$installed = [ordered]@{}
foreach ($tool in $manifest.tools) {
    if ($tool.id -eq 'llvm' -and -not $WithLLVM) {
        Write-DoStep "llvm: skipped (pass -WithLLVM to install the MSVC fallback compiler)"
        continue
    }
    $installed[$tool.id] = Install-DoTool $tool
}

# tools/nasm ships nasm.exe at the archive root; keep a bin/ layout for a uniform PATH.
# (handled by install_to pointing at tools/nasm/bin - assert it here)
foreach ($n in @('cmake', 'ninja', 'nasm')) {
    $bin = Join-Path $DoTools "$n/bin"
    if (-not (Test-Path $bin)) { throw "expected $bin to exist after bootstrap" }
}

Add-DoToolPath -Names @('cmake', 'ninja', 'nasm')
if ($WithLLVM) { Add-DoToolPath -Names @('llvm') }

if (-not $SkipMsvc) {
    Enter-DoMsvcEnv
    # Record the toolchain identity next to the logs so a build log can be traced to it.
    $ids = [ordered]@{
        recorded_at = (Get-Date -Format o)
        tools       = $installed
        msvc        = [ordered]@{
            vc_tools_version = $env:VCToolsVersion
            vc_install_dir   = $env:VCToolsInstallDir
            windows_sdk      = $env:WindowsSDKVersion
            cl               = ((& cl.exe 2>&1 | Select-Object -First 1) -join ' ').Trim()
        }
    }
    Set-DoJsonAtomic (Join-Path $DoLogs 'toolchain.json') $ids
    Write-DoStep "toolchain recorded in target/native-logs/toolchain.json"
}

Write-Host ''
Write-Host 'Portable toolchain ready:' -ForegroundColor Green
foreach ($k in $installed.Keys) { Write-Host ("  {0,-6} {1}" -f $k, $installed[$k]) }
Write-Host ''
Write-Host 'Next: scripts/native/build-all.ps1' -ForegroundColor Green
