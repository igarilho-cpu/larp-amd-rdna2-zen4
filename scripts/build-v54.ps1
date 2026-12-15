<#
.SYNOPSIS
Silicon-Limit v5.4: builds vodka.exe for one hardware profile (Release Fat LTO or a PGO stage).
.DESCRIPTION
One script for both profiles of the v5.4 tree:
  zen4  Ryzen 5 7600X (AVX-512) + RX 6650 XT, ReBAR on   -> target-znver4[-pgo1|-pgo2]
  zen3  Ryzen 7 5700X (AVX2)    + RX 6600M, no ReBAR     -> target-znver3[-pgo1|-pgo2]
It loads the MSVC x64 environment (vcvars64), sets DXC, CARGO_BUILD_JOBS=4 (never more: Fat LTO
is heavy on heat and RAM), builds `--release --locked -p larp --bin vodka`, writes a linker map
beside the exe (for scripts\verify-no-avx512.ps1) and stamps VODKA-BUILD-ID per profile.
It refuses to start while another cargo/rustc build runs: heavy builds go one at a time.
Stages: release (default); pgo1 (instrumented, profiles go to -PgoDir); pgo2 (merges -PgoDir
with the toolchain's llvm-profdata, then builds with the profile).
It never copies the exe anywhere: deploying is a separate, backed-up step.
.EXAMPLE
powershell -NoProfile -File scripts\build-v54.ps1 -Profile zen4
.EXAMPLE
powershell -NoProfile -File scripts\build-v54.ps1 -Profile zen3 -Stage pgo2
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('zen4', 'zen3')][string]$Profile,
    [ValidateSet('release', 'pgo1', 'pgo2')][string]$Stage = 'release',
    [string]$PgoDir,
    [string]$Version = 'v5.4',
    [ValidateRange(1, 4)][int]$Jobs = 2,
    [string]$VcVars = 'C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat',
    [string]$Dxc = 'C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\dxc.exe'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$cpu = if ($Profile -eq 'zen4') { 'znver4' } else { 'znver3' }
$hw = if ($Profile -eq 'zen4') { 'rx6650xt-rebar' } else { 'rx6600m-norebar' }
if (-not $PgoDir) { $PgoDir = Join-Path (Split-Path $repo -Parent) "pgo-data\$Version-$cpu" }

$busy = @(Get-Process -Name cargo, rustc -ErrorAction SilentlyContinue)
if ($busy.Count -gt 0) {
    throw "Another build is running (cargo/rustc PID $($busy.Id -join ', ')). Heavy builds run one at a time."
}
foreach ($p in @($VcVars, $Dxc)) {
    if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { throw "Missing: $p" }
}

# The MSVC x64 environment, as vcvars64 leaves it.
$envDump = & cmd.exe /d /c "`"$VcVars`" >nul && set"
if ($LASTEXITCODE -ne 0) { throw "vcvars64 failed ($LASTEXITCODE)." }
foreach ($line in $envDump) {
    $i = $line.IndexOf('=')
    if ($i -gt 0) { [Environment]::SetEnvironmentVariable($line.Substring(0, $i), $line.Substring($i + 1), 'Process') }
}
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:DXC = $Dxc
$env:CARGO_BUILD_JOBS = "$Jobs"
[System.Diagnostics.Process]::GetCurrentProcess().PriorityClass = 'BelowNormal'

$suffix = if ($Stage -eq 'release') { '' } else { "-$Stage" }
$targetDir = Join-Path $repo "target-$cpu$suffix"
$env:CARGO_TARGET_DIR = $targetDir
$outDir = Join-Path $targetDir 'release'
$map = Join-Path $outDir 'vodka.map'

$flags = @("-C target-cpu=$cpu")
if ($Profile -eq 'zen4') {
    $flags += '-C target-feature=+avx2,+fma,+bmi2,+avx512f,+avx512vl,+avx512bw,+avx512dq'
} else {
    $flags += '-C target-feature=+avx2,+fma,+bmi2'
}
# A bare /MAP names each map after its image, so build scripts and the final
# exe never write the same file; the exe's map is copied beside it below.
$flags += '-C link-arg=/MAP'

$id = "vodka-rdna-$Version-$cpu-$hw"
switch ($Stage) {
    'pgo1' {
        New-Item -ItemType Directory -Force -Path $PgoDir | Out-Null
        $flags += "-C profile-generate=$PgoDir"
        $id += '-pgo-collect'
    }
    'pgo2' {
        $profdata = Join-Path $env:USERPROFILE '.rustup\toolchains\1.98.1-x86_64-pc-windows-msvc\lib\rustlib\x86_64-pc-windows-msvc\bin\llvm-profdata.exe'
        if (-not (Test-Path -LiteralPath $profdata)) { throw "Missing llvm-profdata: $profdata" }
        $raws = @(Get-ChildItem -LiteralPath $PgoDir -Filter '*.profraw' -File -ErrorAction SilentlyContinue)
        if ($raws.Count -eq 0) { throw "No .profraw in ${PgoDir}: run the pgo1 build in game first." }
        $merged = Join-Path $PgoDir 'merged.profdata'
        & $profdata merge -o $merged $PgoDir
        if ($LASTEXITCODE -ne 0) { throw "llvm-profdata merge failed ($LASTEXITCODE)." }
        $flags += "-C profile-use=$merged"
        $flags += '-C llvm-args=-pgo-warn-missing-function'
        $id += '-pgo'
    }
}
$env:RUSTFLAGS = $flags -join ' '
$env:VODKA_BUILD_ID = $id

$cargoArgs = @('build', '--release', '--locked', '-p', 'larp', '--bin', 'vodka')
if ($Profile -eq 'zen3') { $cargoArgs += @('--features', 'zen3-strict') }

Write-Host "=== $id ($Stage) ==="
Write-Host "RUSTFLAGS=$env:RUSTFLAGS"
Write-Host "CARGO_TARGET_DIR=$targetDir  CARGO_BUILD_JOBS=$env:CARGO_BUILD_JOBS"
Push-Location $repo
try {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)." }
    $sw.Stop()
} finally {
    Pop-Location
}

$exe = Join-Path $outDir 'vodka.exe'
$bytes = [IO.File]::ReadAllBytes($exe)
$text = [Text.Encoding]::ASCII.GetString($bytes)
if ($text.IndexOf("VODKA-BUILD-ID:$id;") -lt 0) { throw "The exe does not carry VODKA-BUILD-ID:$id;" }
$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $exe).Hash
Write-Host ("=== OK in {0:n1} min: {1}" -f $sw.Elapsed.TotalMinutes, $exe)
Write-Host "    VODKA-BUILD-ID:$id;  SHA256 $hash"
$newMap = Get-ChildItem -LiteralPath (Join-Path $outDir 'deps') -Filter 'vodka*.map' -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -match '^vodka(-[0-9a-f]+)?\.map$' } |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
if ($newMap) {
    Copy-Item -LiteralPath $newMap.FullName -Destination $map -Force
    Write-Host "    map: $map"
} else {
    Write-Warning "No linker map found under $outDir\deps: verify-no-avx512.ps1 needs it."
}
