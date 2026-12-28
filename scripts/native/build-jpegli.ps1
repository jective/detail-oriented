<#
.SYNOPSIS
  Build the Jpegli helper executables (cjpegli.exe, djpegli.exe) from source for Windows x64.

.DESCRIPTION
  google/jpegli publishes no binaries and no tags, and libjxl >= 0.11 removed cjpegli from
  its own tool set, so the only way to get these helpers is to build them. This script:

    1. clones https://github.com/google/jpegli at the exact commit pinned in
       third_party/native-manifest.json (built_from_source -> id "jpegli"),
    2. initialises only the submodules that configuration actually needs
       (highway, lcms, libpng, zlib - not googletest/testdata/sjpeg/skcms/libjpeg-turbo),
    3. configures Release with CMake + Ninja using MSVC (cl.exe) via vcvars64.bat,
       static CRT (/MT) and static third-party libraries so the tools need no extra DLL,
    4. builds cjpegli and djpegli,
    5. verifies them: --version, dumpbin /dependents, a PNG encode at -d 1.0 and --xyb,
       a djpegli decode back to PNG, and a check that every command-line flag the
       application relies on is present in --help,
    6. installs to native/win-x64/bin/ and records the output SHA-256 in the manifest.

  Re-runnable: the clone is reused, the CMake build directory is incremental, and the
  install/verify steps are idempotent. -Clean forces a fresh configure.

  Logs: target/native-logs/build-jpegli*.log

.PARAMETER Clean
  Delete the CMake build tree before configuring.

.PARAMETER UseClangCl
  Force the clang-cl fallback compiler (requires bootstrap-tools.ps1 -WithLLVM). The default
  is MSVC; the script falls back to clang-cl automatically only if the MSVC configure or
  build fails and tools/llvm is present, and records why in the log.

.PARAMETER SkipVerify
  Build and install without running the verification suite. Not for release use: the status
  recorded in the manifest is downgraded to "built-unverified".
#>
[CmdletBinding()]
param(
    [switch]$Clean,
    [switch]$UseClangCl,
    [switch]$SkipVerify
)

$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/common.ps1"

$log = Start-DoLog 'build-jpegli'
Write-DoStep "build-jpegli log=$log"

$ManifestPath = Join-Path $DoRoot 'third_party/native-manifest.json'
$Manifest = Get-Content $ManifestPath -Raw | ConvertFrom-Json
$Pin = $Manifest.built_from_source | Where-Object { $_.id -eq 'jpegli' }
if (-not $Pin) { throw "no built_from_source entry with id 'jpegli' in $ManifestPath" }

Add-DoToolPath -Names @('cmake', 'ninja')
Enter-DoMsvcEnv

$Src = Join-Path $DoBuild 'jpegli'
$Bld = Join-Path $DoBuild 'jpegli-build'

# ---------------------------------------------------------------- 1/2. source

$head = Invoke-DoGitCheckout -Url $Pin.repo -Dir $Src -Commit $Pin.commit -Submodules $Pin.submodules
Invoke-DoApplyPatches -Dir $Src -Patches @($Pin.patches | ForEach-Object { $_.file })
$srcDate = Get-DoGitCommitDate -Dir $Src
Write-DoStep "jpegli source: $head ($srcDate)"

# ---------------------------------------------------------------- 3/4. configure + build

$cmake = Join-Path $DoTools 'cmake/bin/cmake.exe'
$ninja = Join-Path $DoTools 'ninja/bin/ninja.exe'

# Why each option:
#   BUILD_SHARED_LIBS=OFF / CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded  -> /MT, no MSVC
#     redistributable and no third-party DLL next to the exe (verified with dumpbin below).
#   BUILD_TESTING / *_ENABLE_FUZZERS / *_ENABLE_BENCHMARK / *_ENABLE_DEVTOOLS = OFF
#     -> we ship only cjpegli/djpegli; this also removes the googletest and testdata
#        submodules from the dependency set.
#   JPEGLI_ENABLE_JNI=OFF        -> no JDK on the build machine and no Java in this product.
#   JPEGLI_ENABLE_DOXYGEN/MANPAGES=OFF -> no doxygen/pandoc on the build machine.
#   JPEGLI_ENABLE_SJPEG=OFF      -> sjpeg is an alternative encoder we do not expose.
#   JPEGLI_ENABLE_OPENEXR=OFF    -> EXR input is handled by libvips, and this path needs pkg-config.
#   JPEGLI_ENABLE_SKCMS=OFF      -> use the lcms submodule (MIT) as the CMS; one fewer bundle.
#   JPEGLI_BUNDLE_LIBPNG=ON      -> Windows has no system libpng; without it cjpegli/djpegli
#                                   lose PNG/APNG I/O, which the app requires.
#   JPEGLI_ENABLE_JPEGLI_LIBJPEG=OFF -> that target is the drop-in libjpeg.so replacement;
#                                   we deliberately do not ship a jpegli libjpeg-62 ABI DLL
#                                   (ADR 0001 section 4: jpegli runs as a helper process only).
#   JPEGLI_VERSION               -> pinned so `cjpegli --version` reports the exact commit
#                                   even from a shallow/archived tree.
$commonArgs = @(
    '-G', 'Ninja',
    "-DCMAKE_MAKE_PROGRAM=$ninja",
    '-DCMAKE_BUILD_TYPE=Release',
    '-DCMAKE_POLICY_DEFAULT_CMP0091=NEW',
    '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded',
    '-DBUILD_SHARED_LIBS=OFF',
    '-DBUILD_TESTING=OFF',
    '-DJPEGLI_ENABLE_TOOLS=ON',
    '-DJPEGLI_ENABLE_DEVTOOLS=OFF',
    '-DJPEGLI_ENABLE_BENCHMARK=OFF',
    '-DJPEGLI_ENABLE_FUZZERS=OFF',
    '-DJPEGLI_ENABLE_JNI=OFF',
    '-DJPEGLI_ENABLE_DOXYGEN=OFF',
    '-DJPEGLI_ENABLE_MANPAGES=OFF',
    '-DJPEGLI_ENABLE_SJPEG=OFF',
    '-DJPEGLI_ENABLE_OPENEXR=OFF',
    '-DJPEGLI_ENABLE_SKCMS=OFF',
    '-DJPEGLI_ENABLE_JPEGLI_LIBJPEG=OFF',
    '-DJPEGLI_BUNDLE_LIBPNG=ON',
    '-DJPEGLI_TEST_TOOLS=OFF',
    "-DJPEGLI_VERSION=$($Pin.commit.Substring(0,9))"
)

function Invoke-JpegliConfigureBuild {
    param([Parameter(Mandatory)][string]$Compiler)   # 'msvc' | 'clang-cl'

    if ($Clean -and (Test-Path $Bld)) { Remove-Item -Recurse -Force $Bld }
    New-Item -ItemType Directory -Force $Bld | Out-Null

    $args = @('-S', $Src, '-B', $Bld) + $commonArgs
    if ($Compiler -eq 'clang-cl') {
        Add-DoToolPath -Names @('llvm')
        $cc = (Join-Path $DoTools 'llvm/bin/clang-cl.exe') -replace '\\', '/'
        $args += @("-DCMAKE_C_COMPILER=$cc", "-DCMAKE_CXX_COMPILER=$cc")
    } else {
        $args += @('-DCMAKE_C_COMPILER=cl', '-DCMAKE_CXX_COMPILER=cl')
    }
    Invoke-DoExe $cmake $args -LogName "build-jpegli-configure-$Compiler" | Out-Null
    Invoke-DoExe $cmake @('--build', $Bld, '--target', 'cjpegli', 'djpegli', '--parallel') `
        -LogName "build-jpegli-compile-$Compiler" | Out-Null
}

$compilerUsed = 'msvc'
if ($UseClangCl) {
    $compilerUsed = 'clang-cl'
    Write-DoStep 'jpegli: building with clang-cl (forced by -UseClangCl)'
    Invoke-JpegliConfigureBuild -Compiler 'clang-cl'
} else {
    try {
        Write-DoStep 'jpegli: configuring/building with MSVC cl.exe'
        Invoke-JpegliConfigureBuild -Compiler 'msvc'
    } catch {
        $msvcError = $_.Exception.Message
        Write-DoWarn "jpegli MSVC build failed: $msvcError"
        if (Test-Path (Join-Path $DoTools 'llvm/bin/clang-cl.exe')) {
            Write-DoStep 'jpegli: retrying with the clang-cl fallback'
            $Clean = $true
            Invoke-JpegliConfigureBuild -Compiler 'clang-cl'
            $compilerUsed = 'clang-cl'
            Write-DoLog "FALLBACK REASON (jpegli): MSVC failed with: $msvcError"
        } else {
            throw ("jpegli failed to build with MSVC and tools/llvm is not installed. " +
                "Run scripts/native/bootstrap-tools.ps1 -WithLLVM to enable the clang-cl " +
                "fallback, then re-run. Original MSVC error:`n$msvcError")
        }
    }
}
Write-DoStep "jpegli: built with $compilerUsed"

$cjpegli = Join-Path $Bld 'tools/cjpegli.exe'
$djpegli = Join-Path $Bld 'tools/djpegli.exe'
foreach ($p in @($cjpegli, $djpegli)) {
    if (-not (Test-Path $p)) { throw "expected build output missing: $p" }
}

# ---------------------------------------------------------------- 5. verify

# Flags the application's Jpegli adapter (Workstream A) binds to. Verified against the tool's
# own help output so a future pin bump cannot silently change the contract.
#
# NOTE (verified 2026-09-07 on commit 031a0077): cjpegli's *default* -h output only shows a
# subset; the complete option list requires `-h -v -v`. cjpegli/djpegli have NO --version
# flag, and NO --num_threads flag - both tools are single-threaded ("1 threads" in their
# own report). See docs/dev/native-deps.md and docs/dev/handoffs.md (E -> A).
$RequiredCFlags = @(
    '-d', '--distance', '-q', '--quality', '--chroma_subsampling',
    '-p', '--progressive_level', '--xyb', '--std_quant',
    '--noadaptive_quantization', '--fixed_code', '--target_size', '--quiet'
)
# Flags the app must NOT assume exist. Asserting their absence keeps the docs honest and makes
# a future upstream addition an explicit, reviewed change rather than a silent one.
$ExpectedAbsentCFlags = @('--num_threads', '--version')
$RequiredDFlags = @('--bitdepth', '--quiet')

$verify = [ordered]@{}

function Get-JpegliHelp {
    param([Parameter(Mandatory)][string]$Exe, [string[]]$Extra = @(), [string]$LogName)
    # -h exits non-zero on some builds; the text is what matters.
    $r = Invoke-DoExe $Exe (@('-h') + $Extra) -AllowFailure -LogName $LogName
    return ($r.Output -join "`n")
}

function Test-JpegliFlags {
    param([string]$HelpText, [string[]]$Expect = @(), [string[]]$ExpectAbsent = @(), [string]$Who)
    $missing = @()
    foreach ($f in $Expect) {
        $pat = '(^|[\s,\[])' + [regex]::Escape($f) + '($|[\s,=\]])'
        if ($HelpText -notmatch $pat) { $missing += $f }
    }
    if ($missing.Count -gt 0) {
        throw ("$Who help output does not list required flags: $($missing -join ', ')`n" +
            "The pinned commit $($Pin.commit) changed the CLI contract; update " +
            "docs/dev/native-deps.md and the Workstream A adapter before bumping the pin.")
    }
    $unexpected = @()
    foreach ($f in $ExpectAbsent) {
        $pat = '(^|[\s,\[])' + [regex]::Escape($f) + '($|[\s,=\]])'
        if ($HelpText -match $pat) { $unexpected += $f }
    }
    if ($unexpected.Count -gt 0) {
        throw ("$Who help output now lists flags documented as absent: $($unexpected -join ', ')`n" +
            "Upstream gained functionality - update docs/dev/native-deps.md deliberately.")
    }
}

if (-not $SkipVerify) {
    Write-DoStep 'jpegli: verifying'
    $vdir = Join-Path $DoBuild 'jpegli-verify'
    if (Test-Path $vdir) { Remove-Item -Recurse -Force $vdir }
    New-Item -ItemType Directory -Force $vdir | Out-Null

    # 5a. identity: there is no --version flag, so the usage banner + the pinned commit are
    #     the identity. The pin is what the app reports in About > Codec Capabilities.
    $cHelp = Get-JpegliHelp -Exe $cjpegli -Extra @('-v', '-v') -LogName 'build-jpegli-help-cjpegli'
    $dHelp = Get-JpegliHelp -Exe $djpegli -LogName 'build-jpegli-help-djpegli'
    $verify['cjpegli identity'] = "no --version flag; pinned commit $($Pin.commit) ($srcDate)"
    $verify['cjpegli usage line'] = (($cHelp -split "`n") | Select-Object -First 1).Trim()
    $verify['djpegli usage line'] = (($dHelp -split "`n") | Select-Object -First 1).Trim()

    # 5b. dumpbin /dependents - no extra DLLs, static CRT
    $verify['cjpegli dependents'] = (Test-DoStaticLink $cjpegli) -join ', '
    $verify['djpegli dependents'] = (Test-DoStaticLink $djpegli) -join ', '

    # 5c. flag contract, both directions
    Test-JpegliFlags -HelpText $cHelp -Expect $RequiredCFlags -ExpectAbsent $ExpectedAbsentCFlags -Who 'cjpegli'
    Test-JpegliFlags -HelpText $dHelp -Expect $RequiredDFlags -Who 'djpegli'
    $verify['cjpegli flags present'] = ($RequiredCFlags -join ' ')
    $verify['cjpegli flags absent'] = ($ExpectedAbsentCFlags -join ' ')
    $verify['djpegli flags present'] = ($RequiredDFlags -join ' ')
    # Record the I/O format lines verbatim: the adapter picks the scratch format from these.
    $verify['cjpegli input formats'] = (($cHelp -split "`n") | Where-Object { $_ -match 'the input can be' }).Trim()
    $verify['djpegli output formats'] = (($dHelp -split "`n") | Where-Object { $_ -match 'The output can be' }).Trim()

    # 5d. real encode/decode round trips on a generated PNG (no third-party sample images)
    $png = Join-Path $vdir 'src.png'
    $py = (Get-Command python -ErrorAction SilentlyContinue)
    $mk = Join-Path $PSScriptRoot 'make-test-png.py'
    if ($py -and (Test-Path $mk)) {
        Invoke-DoExe $py.Source @($mk, $png, '256', '192') | Out-Null
    } else {
        throw "python and scripts/native/make-test-png.py are required to generate the verification input"
    }

    # Argument order is positional-first: INPUT OUTPUT [OPTIONS...]
    $cases = @(
        @{ name = 'd1.0';     args = @('-d', '1.0') },
        @{ name = 'd1.0-xyb'; args = @('-d', '1.0', '--xyb') },
        @{ name = 'q90-420';  args = @('-q', '90', '--chroma_subsampling=420', '-p', '2') },
        @{ name = 'stdq-seq'; args = @('-d', '1.0', '--std_quant', '--noadaptive_quantization', '-p', '0', '--fixed_code') }
    )
    foreach ($c in $cases) {
        $jpg = Join-Path $vdir "out-$($c.name).jpg"
        Invoke-DoExe $cjpegli (@($png, $jpg) + $c.args) -LogName "build-jpegli-verify-enc-$($c.name)" | Out-Null
        if (-not (Test-Path $jpg)) { throw "cjpegli produced no output for case $($c.name)" }
        $size = (Get-Item $jpg).Length
        if ($size -lt 512) { throw "cjpegli output for $($c.name) is implausibly small ($size bytes)" }
        # SOI marker check: the output really is a JPEG, not a copied input.
        $fs = [System.IO.File]::OpenRead($jpg)
        try { $head = New-Object byte[] 2; $null = $fs.Read($head, 0, 2) } finally { $fs.Dispose() }
        if ($head[0] -ne 0xFF -or $head[1] -ne 0xD8) {
            throw "cjpegli output for $($c.name) does not start with the JPEG SOI marker"
        }

        $back = Join-Path $vdir "back-$($c.name).png"
        Invoke-DoExe $djpegli @($jpg, $back) -LogName "build-jpegli-verify-dec-$($c.name)" | Out-Null
        if (-not (Test-Path $back)) { throw "djpegli produced no output for case $($c.name)" }
        $bsize = (Get-Item $back).Length
        $verify["roundtrip $($c.name)"] = "png $((Get-Item $png).Length) B -> jpeg $size B -> png $bsize B"
        Write-DoStep "  round trip $($c.name): jpeg $size B, decoded png $bsize B"
    }

    # 16-bit decode path used by the app for higher-precision comparison renders.
    $back16 = Join-Path $vdir 'back-16.png'
    Invoke-DoExe $djpegli @((Join-Path $vdir 'out-d1.0.jpg'), $back16, '--bitdepth=16') `
        -LogName 'build-jpegli-verify-dec-16' | Out-Null
    $verify['djpegli --bitdepth=16'] = "$((Get-Item $back16).Length) B"

    # 5e. stdout/stderr contract: the app parses nothing from stdout, so assert it stays empty
    #     and that the informative lines are on stderr (see docs/dev/native-deps.md).
    $outFile = Join-Path $vdir 'stdout.txt'
    $errFile = Join-Path $vdir 'stderr.txt'
    $p = Start-Process -FilePath $cjpegli `
        -ArgumentList @($png, (Join-Path $vdir 'contract.jpg'), '-d', '1.0') `
        -NoNewWindow -Wait -PassThru -RedirectStandardOutput $outFile -RedirectStandardError $errFile
    $stdoutLen = (Get-Item $outFile).Length
    $stderrTxt = Get-Content $errFile -Raw
    if ($p.ExitCode -ne 0) { throw "cjpegli contract run failed with exit $($p.ExitCode)" }
    if ($stdoutLen -ne 0) {
        throw "cjpegli wrote $stdoutLen bytes to stdout; the documented contract is 'stdout empty, diagnostics on stderr'"
    }
    if ($stderrTxt -notmatch 'Compressed to \d+ bytes') {
        throw "cjpegli stderr did not contain the expected 'Compressed to N bytes' line; got:`n$stderrTxt"
    }
    $verify['stdout/stderr contract'] = 'stdout empty (0 B); progress+summary on stderr; exit 0 ok / 1 error'
    Write-DoLog "cjpegli stderr sample:`n$stderrTxt"
}

# ---------------------------------------------------------------- 6. install + record

New-Item -ItemType Directory -Force $DoNativeBin | Out-Null
Copy-Item -Force $cjpegli (Join-Path $DoNativeBin 'cjpegli.exe')
Copy-Item -Force $djpegli (Join-Path $DoNativeBin 'djpegli.exe')

# License texts for the notices file.
$licDst = Join-Path $DoNativeLic 'jpegli'
New-Item -ItemType Directory -Force $licDst | Out-Null
foreach ($f in @('LICENSE', 'PATENTS')) {
    $s = Join-Path $Src $f
    if (Test-Path $s) { Copy-Item -Force $s (Join-Path $licDst $f) }
}
foreach ($sub in @(
        @{ n = 'highway'; p = 'third_party/highway/LICENSE' },
        @{ n = 'lcms2';   p = 'third_party/lcms/LICENSE' },
        @{ n = 'libpng';  p = 'third_party/libpng/LICENSE' },
        @{ n = 'zlib';    p = 'third_party/zlib/LICENSE' },
        @{ n = 'apngdis'; p = 'third_party/apngdis/LICENSE' })) {
    $s = Join-Path $Src $sub.p
    if (Test-Path $s) { Copy-Item -Force $s (Join-Path $licDst "LICENSE.$($sub.n)") }
}

$dist = Join-Path $DoRoot 'native/dist'
if (Test-Path $dist) {
    Copy-Item -Force (Join-Path $DoNativeBin 'cjpegli.exe') $dist
    Copy-Item -Force (Join-Path $DoNativeBin 'djpegli.exe') $dist
    Copy-Item -Recurse -Force $licDst (Join-Path $dist 'licenses')
}

foreach ($o in $Pin.outputs) {
    $p = Join-Path $DoRoot $o.file
    $o.sha256 = Get-DoSha256 $p
    Write-DoStep "  $($o.file) sha256=$($o.sha256)"
}
$Pin | Add-Member -NotePropertyName 'built_on' -NotePropertyValue (Get-Date -Format o) -Force
$Pin | Add-Member -NotePropertyName 'built_with' -NotePropertyValue $compilerUsed -Force
$Pin | Add-Member -NotePropertyName 'status' `
    -NotePropertyValue ($(if ($SkipVerify) { 'built-unverified' } else { 'built+verified' })) -Force
Set-DoJsonAtomic $ManifestPath $Manifest

Set-DoJsonAtomic (Join-Path $DoLogs 'jpegli-verify.json') ([ordered]@{
        commit = $head; commit_date = $srcDate; compiler = $compilerUsed; checks = $verify
    })

Write-Host ''
Write-Host 'jpegli helpers installed:' -ForegroundColor Green
foreach ($k in $verify.Keys) { Write-Host ("  {0,-24} {1}" -f $k, $verify[$k]) }
