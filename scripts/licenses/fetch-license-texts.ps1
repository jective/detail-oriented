<#
.SYNOPSIS
  Populate third_party/licenses/<component>/ with the verbatim licence text of every native
  component DetailOriented Pro redistributes.

.DESCRIPTION
  Reads third_party/license-sources.json (the hand-reviewed native licence audit) and, for
  each component:

    * copies the text from `local_source` when the repo already has an authoritative copy
      (fetch-native.ps1 and scripts/native/build-*.ps1 extract licence files out of the very
      archives / checkouts that produced the shipped binaries - that copy is better evidence
      than a re-download), otherwise
    * downloads `url` (and `extra_urls`) from the pinned upstream ref.

  Every retrieved text's SHA-256 is written back into third_party/license-sources.json so a
  later run is verifiable and a silently changed upstream file is visible in `git diff`.

  Nothing here is fatal by default: a component whose text cannot be retrieved is reported and
  recorded with `"fetch_status": "failed: <reason>"`, and THIRD-PARTY-NOTICES.md then cites
  the canonical URL instead of inlining a text we do not have. Pass -Strict to make any
  failure an error (CI uses -Strict once every URL is known good).

.PARAMETER Strict
  Exit non-zero if any component's licence text could not be retrieved.

.PARAMETER Offline
  Only use `local_source` copies; never touch the network. Useful in a sandboxed CI job.

.PARAMETER Verify
  Change nothing and use no network: check that every committed text exists and matches the
  SHA-256 recorded in license-sources.json. This is what CI runs.

.PARAMETER Only
  Restrict to these component ids (comma separated), for iterating on one broken URL.
#>
[CmdletBinding()]
param(
    [switch]$Strict,
    [switch]$Offline,
    [switch]$Verify,
    [string[]]$Only = @()
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$SourcesPath = Join-Path $Root 'third_party/license-sources.json'
$OutRoot = Join-Path $Root 'third_party/licenses'

if (-not (Test-Path $SourcesPath)) { throw "missing $SourcesPath" }
$doc = Get-Content $SourcesPath -Raw | ConvertFrom-Json
New-Item -ItemType Directory -Force $OutRoot | Out-Null

# Hash as git stores the file (LF), so a CRLF working copy still verifies.
function Get-Sha256Lf([string]$Path) {
    $latin1 = [System.Text.Encoding]::GetEncoding(28591)
    $text = $latin1.GetString([System.IO.File]::ReadAllBytes($Path)).Replace("`r`n", "`n")
    $hash = [System.Security.Cryptography.SHA256]::HashData($latin1.GetBytes($text))
    return [System.Convert]::ToHexString($hash).ToLowerInvariant()
}

function Get-Sha256Text([string]$Path) {
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

<#
Download one licence text. Handles the googlesource "?format=TEXT" endpoints, which return
base64 rather than plain text.
#>
function Get-LicenseText {
    param([Parameter(Mandatory)][string]$Url, [Parameter(Mandatory)][string]$Destination)
    $prev = $ProgressPreference
    $ProgressPreference = 'SilentlyContinue'
    try {
        # gitlab.freedesktop.org serves an interstitial HTML page to PowerShell's default
        # user agent and the raw file to a plain HTTP client, so ask as one.
        $r = Invoke-WebRequest -Uri $Url -UseBasicParsing -MaximumRedirection 10 `
            -Headers @{ 'User-Agent' = 'curl/8.0.0'; 'Accept' = '*/*' }
    } finally {
        $ProgressPreference = $prev
    }
    $bytes = $r.Content
    if ($bytes -is [string]) { $bytes = [System.Text.Encoding]::UTF8.GetBytes($bytes) }
    if ($Url -match 'format=TEXT') {
        $b64 = [System.Text.Encoding]::ASCII.GetString($bytes)
        $bytes = [System.Convert]::FromBase64String(($b64 -replace '\s', ''))
    }
    $text = [System.Text.Encoding]::UTF8.GetString($bytes)
    if ($text.Length -lt 40) { throw "retrieved text is only $($text.Length) characters - not a licence" }
    if ($text -match '(?i)^\s*<!doctype html|^\s*<html') { throw 'retrieved an HTML page, not a raw file' }
    # Normalise to LF so the committed texts do not churn between platforms.
    $text = ($text -replace "`r`n", "`n")
    [System.IO.File]::WriteAllText($Destination, $text, (New-Object System.Text.UTF8Encoding($false)))
    return $Destination
}

if ($Verify) {
    $bad = @()
    foreach ($c in $doc.components) {
        foreach ($name in $c.license_files) {
            $path = Join-Path $OutRoot "$($c.id)/$name"
            $want = ($c.fetched | Where-Object { $_.file -eq $name }).sha256
            if (-not (Test-Path -LiteralPath $path)) { $bad += "$($c.id)/$name is missing" }
            elseif (-not $want) { $bad += "$($c.id)/$name has no recorded sha256" }
            elseif ((Get-Sha256Lf $path) -ne $want) { $bad += "$($c.id)/$name does not match its recorded sha256" }
        }
    }
    if ($bad) { throw ("licence texts:`n  " + ($bad -join "`n  ")) }
    Write-Host "licence texts verified for $($doc.components.Count) components"
    exit 0
}

$results = New-Object System.Collections.ArrayList
$failures = 0

foreach ($c in $doc.components) {
    if ($Only.Count -gt 0 -and $Only -notcontains $c.id) { continue }
    $dir = Join-Path $OutRoot $c.id
    New-Item -ItemType Directory -Force $dir | Out-Null

    # Map each wanted file name -> where to get it.
    $wanted = [ordered]@{}
    $names = @($c.license_files)
    for ($i = 0; $i -lt $names.Count; $i++) {
        $name = $names[$i]
        $src = $null
        if ($c.PSObject.Properties.Name -contains 'extra_urls' -and $c.extra_urls -and
            ($c.extra_urls.PSObject.Properties.Name -contains $name)) {
            $src = @{ kind = 'url'; value = $c.extra_urls.$name }
        } elseif ($i -eq 0 -and $c.url) {
            $src = @{ kind = 'url'; value = $c.url }
        }
        $wanted[$name] = $src
    }

    $localDir = $null
    $localFile = $null
    if ($c.PSObject.Properties.Name -contains 'local_source' -and $c.local_source) {
        $lp = Join-Path $Root $c.local_source
        if (Test-Path $lp) {
            if ((Get-Item $lp) -is [System.IO.DirectoryInfo]) { $localDir = $lp } else { $localFile = $lp }
        }
    }

    $got = @()
    $err = $null
    foreach ($name in @($wanted.Keys)) {
        $dest = Join-Path $dir $name
        $done = $false

        # 1. authoritative local copy taken from the same archive/checkout as the binary
        if ($localDir) {
            $lf = Join-Path $localDir $name
            if (Test-Path $lf) { Copy-Item -Force $lf $dest; $done = $true; $origin = "local:$($c.local_source)/$name" }
        }
        if (-not $done -and $localFile -and $wanted.Count -eq 1) {
            Copy-Item -Force $localFile $dest; $done = $true; $origin = "local:$($c.local_source)"
        }

        # 2. pinned upstream URL
        if (-not $done -and -not $Offline) {
            $u = $wanted[$name]
            $urls = @()
            if ($u) { $urls += $u.value }
            if ($name -eq @($wanted.Keys)[0] -and $c.PSObject.Properties.Name -contains 'url_fallback' -and $c.url_fallback) {
                $urls += $c.url_fallback
            }
            foreach ($url in $urls) {
                try {
                    Get-LicenseText -Url $url -Destination $dest | Out-Null
                    $done = $true; $origin = $url
                    break
                } catch {
                    $err = "$name <- $url : $($_.Exception.Message)"
                }
            }
        }

        if ($done) {
            $got += [ordered]@{ file = $name; sha256 = (Get-Sha256Text $dest); origin = $origin }
        } else {
            if (-not $err) { $err = "$name : no local_source and no url" }
        }
    }

    $status = if ($got.Count -eq $wanted.Count) { 'ok' }
    elseif ($got.Count -gt 0) { "partial: $err" }
    else { "failed: $err" }
    if ($status -ne 'ok') { $failures++ }

    $c | Add-Member -NotePropertyName 'fetched' -NotePropertyValue $got -Force
    $c | Add-Member -NotePropertyName 'fetch_status' -NotePropertyValue $status -Force
    $c | Add-Member -NotePropertyName 'fetched_on' -NotePropertyValue (Get-Date -Format 'yyyy-MM-dd') -Force

    $colour = if ($status -eq 'ok') { 'Green' } else { 'Yellow' }
    Write-Host ("{0,-18} {1,-4} {2}" -f $c.id, "$($got.Count)/$($wanted.Count)", $status) -ForegroundColor $colour
    [void]$results.Add([ordered]@{ id = $c.id; status = $status })
}

$doc | Add-Member -NotePropertyName 'last_fetch' -NotePropertyValue (Get-Date -Format o) -Force
$json = ($doc | ConvertTo-Json -Depth 32) -replace "`r`n", "`n"
if (-not $json.EndsWith("`n")) { $json += "`n" }
[System.IO.File]::WriteAllText($SourcesPath, $json, (New-Object System.Text.UTF8Encoding($false)))

Write-Host ''
Write-Host "components: $($results.Count), incomplete: $failures" -ForegroundColor Cyan
Write-Host "texts in: $OutRoot"
if ($failures -gt 0 -and $Strict) {
    throw "$failures component(s) have no complete licence text (see third_party/license-sources.json .fetch_status)"
}
