<#
.SYNOPSIS
  Build do-worker and stage it as the Tauri sidecar (src-tauri/binaries/do-worker-<triple>.exe).
  Run before `cargo tauri dev` / `cargo tauri build`. CI runs this too.
#>
param([string]$Profile = "release")
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$triple = (rustc -vV | Select-String '^host: (.*)$').Matches[0].Groups[1].Value
# Use cargo's `--profile` so no flag string has to survive PowerShell-to-native argument
# quoting (an earlier `@('--release')` splat reached cargo as a bare `-`).
$cargoProfile = if ($Profile -eq 'release') { 'release' } else { 'dev' }
# A shipped do-worker.exe must not carry the build machine's paths. Only for release, so a
# `cargo tauri dev` loop keeps the default fingerprint and does not rebuild the world; and
# only when the caller has not already set the flags (CI sets them job-wide), because the
# sidecar and the app have to be built with the same ones.
if ($Profile -eq 'release' -and -not $env:RUSTFLAGS -and -not $env:CARGO_ENCODED_RUSTFLAGS) {
    & (Join-Path $PSScriptRoot 'release/release-rustflags.ps1') -Apply
    if ($LASTEXITCODE -ne 0) { throw 'could not compute the release rustflags' }
}
& cargo build -p do-worker --profile $cargoProfile
if ($LASTEXITCODE -ne 0) { throw "do-worker build failed" }
$dir = if ($Profile -eq 'release') { 'release' } else { 'debug' }
New-Item -ItemType Directory -Force (Join-Path $Root 'src-tauri/binaries') | Out-Null
Copy-Item -Force (Join-Path $Root "target/$dir/do-worker.exe") (Join-Path $Root "src-tauri/binaries/do-worker-$triple.exe")
Write-Host "staged src-tauri/binaries/do-worker-$triple.exe ($Profile)"
