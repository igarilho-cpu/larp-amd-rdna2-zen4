<#
.SYNOPSIS
Silicon-Limit v5.4: builds the portable package of one hardware profile (gate G-PKG).
.DESCRIPTION
Assembles <OutDir>\Larp-v5.4-<profile>\ and <OutDir>\Larp-v5.4-<profile>.zip from an allowlist:
  bin\larp.exe                  the profile's vodka.exe (-Exe; default: the PGO build if present, else release)
  bin\launch.ps1                packaging\launch.ps1 (this repo)
  bin\D3D12\D3D12Core.dll       from -RuntimeBin (never d3d12SDKLayers.dll: debug layer only)
  bin\fsr\, fsr-full\, fsr-lite\, fsr-models.json   (fsr-full/lite provisioned by setup-fsr4-models.ps1)
  bin\shader-replace\           VODKA 0.7.0 replacement shaders, from -RuntimeBin (read only)
  bin\SDL3.dll, msvcp140.dll, vcruntime140*.dll, configure.ps1   from -RuntimeBin
  everything in packaging\profiles\<profile>\ (user.env, options.ini, user.ps1, .cmd, settings presets,
  LEIA-ME), data\7952987A\settings.ini from the profile's settings.ini, LICENSE.txt
The output folder must be new (or one this script made before: it carries .vodka-package): packages
already in pacotes-para-envio are never touched. Afterwards the zip is re-read and the gate fails if it
holds d3d12SDKLayers.dll, misses a required file, or its fsr-full/fsr-lite differ from fsr-models.json.
SHA256SUMS.txt is written beside the zip.

-Public makes the package of a GitHub release instead: only this project's own files (larp.exe, the
launcher, the profile, packaging\public and the two download scripts). Nothing of AMD, Microsoft, SDL or
VODKA's shader pack goes in: Baixar-Componentes.cmd fetches them from their publishers. The gate fails if
any other binary got in.
.EXAMPLE
powershell -NoProfile -File scripts\package-profile.ps1 -Profile zen4-rx6650xt -Version v5.7.1 -Public -Exe target-znver4\release\vodka.exe
.EXAMPLE
powershell -NoProfile -File scripts\package-profile.ps1 -Profile zen3-rx6600m-norebar -FsrArchive ..\..\downloads-referencia\fsr4.1.2-cyboman-rx6000-2026-11-22.7z
.EXAMPLE
powershell -NoProfile -File scripts\package-profile.ps1 -Profile zen3-rx6600m-norebar -Verify
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('zen3-rx6600m-norebar', 'zen4-rx6650xt')][string]$Profile,
    [string]$Exe,
    [string]$RuntimeBin,
    [string]$FsrArchive,
    [string]$OutDir,
    [string]$Version = 'v5.4',
    [switch]$Public,
    [switch]$Verify
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem

$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$root = Split-Path (Split-Path $repo -Parent) -Parent   # ...\Emuladores-GTA6
if (-not $RuntimeBin) { $RuntimeBin = Join-Path $root 'jogar\Larp\bin' }
if (-not $OutDir) { $OutDir = Join-Path $root "pacotes-para-envio\$Version-$(if ($Public) { 'publico-' })$Profile" }
$name = if ($Public) { "vodka-rdna-$Version-$Profile" } else { "Larp-$Version-$Profile" }
$stage = Join-Path $OutDir $name
$zip = Join-Path $OutDir "$name.zip"
$marker = Join-Path $OutDir '.vodka-package'
$cpu = if ($Profile -like 'zen4*') { 'znver4' } else { 'znver3' }

function Get-Sha([string]$p) { (Get-FileHash -Algorithm SHA256 -LiteralPath $p).Hash.ToUpperInvariant() }

function Test-Package([string]$zipPath) {
    $bad = @()
    $z = [IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
        $entries = @{}
        foreach ($e in $z.Entries) { $entries[$e.FullName.Replace('\', '/').ToLowerInvariant()] = $e }
        foreach ($k in $entries.Keys) {
            if ($k -like '*d3d12sdklayers.dll') { $bad += "forbidden: $k (debug layer)" }
        }
        $prefix = "$name/".ToLowerInvariant()
        $required = if ($Public) {
            @('bin/larp.exe', 'bin/launch.ps1', 'bin/configure.ps1', 'scripts/get-runtimes.ps1', 'scripts/shader-pack.sha256',
                'scripts/setup-fsr4-models.ps1', 'baixar-componentes.cmd', 'leia-me.txt', 'license.txt',
                'user.env', 'options.ini', 'data/7952987a/settings.ini')
        } else { @('bin/larp.exe', 'bin/launch.ps1', 'bin/d3d12/d3d12core.dll', 'bin/fsr/amd_fidelityfx_loader_dx12.dll',
            'bin/fsr/amd_fidelityfx_upscaler_dx12.dll', 'bin/fsr/amd_fidelityfx_framegeneration_dx12.dll', 'bin/fsr-models.json',
            'bin/fsr-full/amd_fidelityfx_upscaler_dx12.dll', 'bin/fsr-lite/amd_fidelityfx_upscaler_dx12.dll',
            'user.env', 'options.ini', 'data/7952987a/settings.ini') }
        foreach ($r in $required) { if (-not $entries.ContainsKey($prefix + $r)) { $bad += "missing: $r" } }
        if ($Public) {
            foreach ($k in $entries.Keys) {
                if ($k -match '\.(dll|exe|dxil|bin|xs|rpf)$' -and $k -ne ($prefix + 'bin/larp.exe')) { $bad += "not ours to publish: $k" }
                if ($k -match '/(storage|saves|cache|logs)/|game-dir\.txt$') { $bad += "personal data: $k" }
            }
        } elseif (-not @($entries.Keys | Where-Object { $_ -like "$($prefix)bin/shader-replace/*.dxil" }).Count) { $bad += 'missing: bin/shader-replace/*.dxil' }
        $cmds = @($entries.Keys | Where-Object { $_ -match '^[^/]+/[^/]*jogar[^/]*\.cmd$' })
        if ($cmds.Count -lt 4) { $bad += "only $($cmds.Count) Jogar-*.cmd shortcuts (need the 4: Series S/X, Com/Sem RT)" }
        $manEntry = if ($Public) { $null } else { $entries[$prefix + 'bin/fsr-models.json'] }
        if ($manEntry) {
            $sr = New-Object IO.StreamReader($manEntry.Open())
            $man = $sr.ReadToEnd() | ConvertFrom-Json; $sr.Dispose()
            foreach ($model in @('full', 'lite')) {
                foreach ($prop in $man.models.$model.files.PSObject.Properties) {
                    $e = $entries["$($prefix)bin/fsr-$model/$($prop.Name)".ToLowerInvariant()]
                    if (-not $e) { $bad += "missing: bin/fsr-$model/$($prop.Name)"; continue }
                    $s = $e.Open()
                    try { $h = ([BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($s))).Replace('-', '') } finally { $s.Dispose() }
                    if ($h -ne "$($prop.Value)".ToUpperInvariant()) { $bad += "bin/fsr-$model/$($prop.Name) differs from fsr-models.json" }
                }
            }
        }
        $exeEntry = $entries[$prefix + 'bin/larp.exe']
        if ($exeEntry) {
            $ms = New-Object IO.MemoryStream; $s = $exeEntry.Open(); $s.CopyTo($ms); $s.Dispose()
            $text = [Text.Encoding]::ASCII.GetString($ms.ToArray())
            $m = [regex]::Match($text, 'VODKA-BUILD-ID:([^;\x00]+);')
            if (-not $m.Success) { $bad += 'bin/larp.exe carries no VODKA-BUILD-ID' }
            elseif ($m.Groups[1].Value -notlike "*$cpu*") { $bad += "bin/larp.exe is $($m.Groups[1].Value), not a $cpu build" }
            else { Write-Host "  larp.exe: VODKA-BUILD-ID:$($m.Groups[1].Value);" }
        }
    } finally { $z.Dispose() }
    return $bad
}

if ($Verify) {
    if (-not (Test-Path -LiteralPath $zip)) { throw "No package at $zip" }
    $bad = @(Test-Package $zip)
    $sums = Join-Path $OutDir 'SHA256SUMS.txt'
    if (Test-Path -LiteralPath $sums) {
        $line = Get-Content -LiteralPath $sums | Where-Object { $_ -like "*$name.zip" } | Select-Object -First 1
        if ($line -and ($line -split '\s+')[0].ToUpperInvariant() -ne (Get-Sha $zip)) { $bad += 'SHA256SUMS.txt does not match the zip' }
    } else { $bad += 'no SHA256SUMS.txt' }
    if ($bad.Count -eq 0) { Write-Host "PASS $zip ($(if ($Public) { 'only our own files' } else { 'no d3d12SDKLayers.dll, fsr-full/lite match' }), 4 shortcuts)" -ForegroundColor Green; exit 0 }
    foreach ($b in $bad) { Write-Host "  - $b" -ForegroundColor Yellow }
    Write-Host "FAIL package_bad=$($bad.Count)" -ForegroundColor Red
    exit 1
}

# ---- build ----
$profileDir = Join-Path $repo "packaging\profiles\$Profile"
$launch = Join-Path $repo 'packaging\launch.ps1'
foreach ($p in @($profileDir, $launch, $RuntimeBin)) { if (-not (Test-Path -LiteralPath $p)) { throw "Missing $p" } }
if (-not $Exe) {
    $pgo = Join-Path $repo "target-$cpu-pgo2\release\vodka.exe"
    $rel = Join-Path $repo "target-$cpu\release\vodka.exe"
    $Exe = if (Test-Path -LiteralPath $pgo) { $pgo } else { $rel }
}
if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) { throw "Missing exe $Exe (build it with scripts\build-v54.ps1)" }

if (Test-Path -LiteralPath $OutDir) {
    if (-not (Test-Path -LiteralPath $marker)) { throw "$OutDir exists and was not made by this script: choose a new -OutDir (existing packages are never touched)." }
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
} else {
    New-Item -ItemType Directory -Path $OutDir | Out-Null
    Set-Content -LiteralPath $marker -Value "made by scripts\package-profile.ps1 $(Get-Date -Format s)" -Encoding ASCII
}
$bin = Join-Path $stage 'bin'
New-Item -ItemType Directory -Force -Path $bin | Out-Null

Copy-Item -LiteralPath $Exe -Destination (Join-Path $bin 'larp.exe')
Copy-Item -LiteralPath $launch -Destination (Join-Path $bin 'launch.ps1')
if ($Public) {
    Copy-Item -LiteralPath (Join-Path $RuntimeBin 'configure.ps1') -Destination (Join-Path $bin 'configure.ps1')
    $tools = Join-Path $stage 'scripts'
    New-Item -ItemType Directory -Path $tools | Out-Null
    foreach ($f in @('get-runtimes.ps1', 'shader-pack.sha256', 'setup-fsr4-models.ps1')) { Copy-Item -LiteralPath (Join-Path $PSScriptRoot $f) -Destination (Join-Path $tools $f) }
    Get-ChildItem -LiteralPath (Join-Path $repo 'packaging\public') -File | Copy-Item -Destination $stage
} else {
New-Item -ItemType Directory -Path (Join-Path $bin 'D3D12') | Out-Null
Copy-Item -LiteralPath (Join-Path $RuntimeBin 'D3D12\D3D12Core.dll') -Destination (Join-Path $bin 'D3D12\D3D12Core.dll')
foreach ($f in @('SDL3.dll', 'msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll', 'configure.ps1')) {
    $src = Join-Path $RuntimeBin $f
    if (Test-Path -LiteralPath $src) { Copy-Item -LiteralPath $src -Destination (Join-Path $bin $f) }
}
Copy-Item -LiteralPath (Join-Path $RuntimeBin 'fsr') -Destination (Join-Path $bin 'fsr') -Recurse
$sr = Join-Path $RuntimeBin 'shader-replace'
New-Item -ItemType Directory -Path (Join-Path $bin 'shader-replace') | Out-Null
Get-ChildItem -LiteralPath $sr -File | Copy-Item -Destination (Join-Path $bin 'shader-replace')

# fsr-full / fsr-lite: provision from the archive, or copy an install's verified ones.
if ($FsrArchive) {
    & (Join-Path $PSScriptRoot 'setup-fsr4-models.ps1') -BinDir $bin -ArchivePath $FsrArchive
} elseif (Test-Path -LiteralPath (Join-Path $RuntimeBin 'fsr-models.json')) {
    & (Join-Path $PSScriptRoot 'setup-fsr4-models.ps1') -BinDir $RuntimeBin -Verify
    if ($LASTEXITCODE -ne 0) { throw "fsr-full/fsr-lite in $RuntimeBin do not verify" }
    foreach ($d in @('fsr-full', 'fsr-lite')) { Copy-Item -LiteralPath (Join-Path $RuntimeBin $d) -Destination (Join-Path $bin $d) -Recurse }
    Copy-Item -LiteralPath (Join-Path $RuntimeBin 'fsr-models.json') -Destination (Join-Path $bin 'fsr-models.json')
} else {
    throw 'Give -FsrArchive (fsr4.1.2-cyboman-rx6000-2026-11-22.7z) or provision the install first.'
}
}

foreach ($f in Get-ChildItem -LiteralPath $profileDir -File) {
    if ($f.Name -eq 'settings.ini' -or ($Public -and $f.Name -in 'Teste-Noite.cmd', 'LEIA-ME.txt')) { continue }
    Copy-Item -LiteralPath $f.FullName -Destination (Join-Path $stage $f.Name)
}
$data = Join-Path $stage 'data\7952987A'
New-Item -ItemType Directory -Force -Path $data | Out-Null
Copy-Item -LiteralPath (Join-Path $profileDir 'settings.ini') -Destination (Join-Path $data 'settings.ini')
Copy-Item -LiteralPath (Join-Path $repo 'LICENSE') -Destination (Join-Path $stage 'LICENSE.txt')
$hashExe = Get-Sha (Join-Path $bin 'larp.exe')
Set-Content -LiteralPath (Join-Path $stage 'BUILD.txt') -Encoding UTF8 -Value @(
    "Silicon-Limit $Version - $Profile",
    "bin\larp.exe SHA256 $hashExe",
    "source: $(& git -C $repo rev-parse --short HEAD 2>$null) (branch $(& git -C $repo rev-parse --abbrev-ref HEAD 2>$null))",
    "made: $(Get-Date -Format s)"
)
if (Get-ChildItem -LiteralPath $stage -Recurse -File | Where-Object { $_.Name -ieq 'd3d12SDKLayers.dll' }) { throw 'd3d12SDKLayers.dll got into the package' }

[IO.Compression.ZipFile]::CreateFromDirectory($stage, $zip, [IO.Compression.CompressionLevel]::Optimal, $true)
$zipHash = Get-Sha $zip
Set-Content -LiteralPath (Join-Path $OutDir 'SHA256SUMS.txt') -Value "$zipHash  $name.zip" -Encoding ASCII
Write-Host ("  {0}  ({1:n1} MB)  SHA256 {2}" -f $zip, ((Get-Item -LiteralPath $zip).Length / 1MB), $zipHash)

$bad = @(Test-Package $zip)
if ($bad.Count) { foreach ($b in $bad) { Write-Host "  - $b" -ForegroundColor Yellow }; Write-Host "FAIL package_bad=$($bad.Count)" -ForegroundColor Red; exit 1 }
Write-Host "PASS $zip ($(if ($Public) { 'only our own files' } else { 'no d3d12SDKLayers.dll, fsr-full/lite match' }), 4 shortcuts)" -ForegroundColor Green
