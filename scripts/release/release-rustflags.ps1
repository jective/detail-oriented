<#
.SYNOPSIS
  The complete rustc flag set for a build whose binaries get shipped: the flags from
  .cargo/config.toml plus `--remap-path-prefix` entries that keep the build machine's
  absolute paths out of the product.

.DESCRIPTION
  Release binaries otherwise carry a build-machine path for every panic and assertion site in
  every dependency — on the order of a thousand per executable — of the form
  `C:\Users\<name>\.cargo\registry\src\index.crates.io-*\<crate>\src\*.rs`. Shipping those
  publishes the builder's user name and directory layout, and
  scripts/release/smoke-check.ps1 fails the bundle over it.

  Cargo's `trim-paths` profile option is the direct fix and makes this script unnecessary,
  but it is still unstable as of Cargo 1.98 and is rejected outright by the pinned toolchain,
  so `--remap-path-prefix` is the stable equivalent. If `trim-paths` stabilises on the pinned
  version, prefer it and delete this. The prefixes are absolute and therefore machine-specific,
  which is why they are computed here rather than written into .cargo/config.toml.

  **The trap this script exists to avoid.** Setting RUSTFLAGS (or CARGO_ENCODED_RUSTFLAGS)
  *replaces* `target.<triple>.rustflags` from .cargo/config.toml — it does not append to it.
  Setting the remaps naively therefore drops `-C target-feature=+crt-static`, silently
  changing the CRT linkage the whole native bundle depends on. This script reads the
  configured flags back out of .cargo/config.toml and carries them over, and throws if it
  cannot find them, so that drift is an error rather than a wrong binary.

.PARAMETER Apply
  Set CARGO_ENCODED_RUSTFLAGS in this process, so any cargo invoked after it in the same
  PowerShell session inherits the flags. Handles paths containing spaces.

.PARAMETER GitHubEnv
  Append `RUSTFLAGS=...` to $env:GITHUB_ENV, making it job-wide in GitHub Actions so every
  cargo step shares one fingerprint and nothing is rebuilt twice. Space-separated, so this
  throws if any path contains a space — use -Apply in that case.

.PARAMETER Triple
  The target triple whose configured rustflags to carry over. Defaults to the host.

.EXAMPLE
  ./scripts/release/release-rustflags.ps1 -Apply
  pnpm exec tauri build --bundles msi
#>
param(
    [switch]$Apply,
    [switch]$GitHubEnv,
    [string]$Triple
)
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not $Triple) {
    $Triple = (rustc -vV | Select-String '^host: (.*)$').Matches[0].Groups[1].Value
}

# ---- carry over whatever .cargo/config.toml configures for this triple -------------------

$configPath = Join-Path $Root '.cargo/config.toml'
if (-not (Test-Path $configPath)) { throw "no .cargo/config.toml at $configPath" }
$config = Get-Content $configPath -Raw

$pattern = "(?ms)^\[target\.(?:'|`")?$([regex]::Escape($Triple))(?:'|`")?\]\s*(.*?)(?=^\[|\z)"
$section = [regex]::Match($config, $pattern)
if (-not $section.Success) {
    throw "no [target.$Triple] section in .cargo/config.toml. If the target's flags moved, " +
    "update this script: RUSTFLAGS replaces them rather than adding to them, so they have " +
    "to be repeated here or they are lost."
}
$arrayMatch = [regex]::Match($section.Groups[1].Value, '(?ms)rustflags\s*=\s*\[(.*?)\]')
if (-not $arrayMatch.Success) {
    throw "[target.$Triple] in .cargo/config.toml has no rustflags array. See the note above."
}
$flags = [regex]::Matches($arrayMatch.Groups[1].Value, '"([^"]*)"') |
    ForEach-Object { $_.Groups[1].Value }
if (-not $flags) { throw "[target.$Triple].rustflags parsed as empty. See the note above." }

# ---- the remaps -------------------------------------------------------------------------

$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$cargoHome = $cargoHome.TrimEnd('\', '/')
$repo = $Root.TrimEnd('\', '/')

# Dependency sources, then the workspace itself. The replacements are deliberately not
# plausible local paths, so a leak is obvious in a binary dump rather than looking like a
# real directory.
$remaps = [ordered]@{
    (Join-Path $cargoHome 'registry') = '/cargo-registry'
    (Join-Path $cargoHome 'git')      = '/cargo-git'
    $repo                             = '/detailoriented'
}
# `--remap-path-prefix` is a top-level rustc flag, not a `-C` codegen option: passing it as
# `-C remap-path-prefix=...` fails with "unknown codegen option".
foreach ($from in $remaps.Keys) {
    $flags += "--remap-path-prefix=$from=$($remaps[$from])"
}

# ---- emit -------------------------------------------------------------------------------

if ($Apply) {
    # 0x1f-separated, which is how cargo expects an encoded flag list and the only form that
    # survives a path containing a space.
    $env:CARGO_ENCODED_RUSTFLAGS = ($flags -join "`u{001f}")
    # RUSTFLAGS would be ignored while the encoded form is set; clear it so a stale value in
    # the session cannot confuse a later cargo invocation.
    Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
    Write-Host "CARGO_ENCODED_RUSTFLAGS set ($($flags.Count) flags, $($remaps.Count) remaps)"
}

if ($GitHubEnv) {
    if (-not $env:GITHUB_ENV) { throw '-GitHubEnv used outside GitHub Actions' }
    $spaced = $flags | Where-Object { $_ -match '\s' }
    if ($spaced) {
        throw ("cannot use -GitHubEnv: these flags contain whitespace and RUSTFLAGS is " +
            "space-separated — use -Apply instead: " + ($spaced -join ', '))
    }
    "RUSTFLAGS=$($flags -join ' ')" | Out-File -Append -Encoding utf8 $env:GITHUB_ENV
    Write-Host "RUSTFLAGS written to GITHUB_ENV ($($flags.Count) flags)"
}

if (-not $Apply -and -not $GitHubEnv) { $flags -join ' ' }
