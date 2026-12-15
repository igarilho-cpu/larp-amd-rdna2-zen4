<#
.SYNOPSIS
Silicon-Limit v5.4: provisions bin\fsr-full and bin\fsr-lite (FSR 4 Full / Lite for RX 6000) and
verifies them (gate G-FSR).
.DESCRIPTION
Source: fsr4.1.2-cyboman-rx6000-2026-11-22.7z (release dll-2026-11-22 of
zgauthier2000/fsr4-shader-performance-overrides), checked against its pinned SHA-256 before anything
is touched. It holds modified amd_fidelityfx_upscaler_dx12.dll files only (see its NOTICE.md):
  bin\fsr-full  = exact\amd_fidelityfx_upscaler_dx12.dll         (FSR 4 full network, AMD's picture)
  bin\fsr-lite  = 4.1.2l-exact\amd_fidelityfx_upscaler_dx12.dll  (FSR 4.1.2 Lite network, AMD's picture)
Each folder also gets the loader and frame generation DLLs from bin\fsr, which must match the pins of
scripts\get-runtimes.ps1 (AMD's signed GPUOpen files), and the archive's NOTICE.md.
bin\fsr itself is never changed: it stays the official fallback the build uses when a model folder is
missing or incomplete. A manifest, bin\fsr-models.json, records every file's SHA-256.
The build picks the folder from settings.ini `fsr4_model = full|lite` (or LARP_FSR4_MODEL) at start.
.PARAMETER ArchivePath
The local .7z. Required unless -Download or -Verify.
.PARAMETER Download
Opt-in: fetch the .7z from its fixed GitHub release URL (hosts allow-listed) into -DownloadDir,
then verify it like a local one.
.PARAMETER Verify
Only re-hash what is installed against bin\fsr-models.json and the pins (exit 0 = PASS).
.EXAMPLE
powershell -NoProfile -File scripts\setup-fsr4-models.ps1 -BinDir ..\..\jogar\Larp\bin -ArchivePath ..\..\downloads-referencia\fsr4.1.2-cyboman-rx6000-2026-11-22.7z
.EXAMPLE
powershell -NoProfile -File scripts\setup-fsr4-models.ps1 -BinDir ..\..\jogar\Larp\bin -Verify
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$BinDir,
    [string]$ArchivePath,
    [switch]$Download,
    [string]$DownloadDir,
    [switch]$Verify,
    [switch]$Force,
    [string]$SevenZip = 'C:\Program Files\7-Zip\7z.exe'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

$ArchiveName = 'fsr4.1.2-cyboman-rx6000-2026-11-22.7z'
$ArchiveSha256 = '4DFB9C0CEC1267AAE759ED787AAAC70D5DD0EF1A8125FCB8CEF259BCC24F0181'
$ArchiveUrl = "https://github.com/zgauthier2000/fsr4-shader-performance-overrides/releases/download/dll-2026-11-22/$ArchiveName"
$AllowedHosts = @('github.com', 'objects.githubusercontent.com', 'release-assets.githubusercontent.com')
$Upscaler = 'amd_fidelityfx_upscaler_dx12.dll'
$Loader = 'amd_fidelityfx_loader_dx12.dll'
$FrameGen = 'amd_fidelityfx_framegeneration_dx12.dll'
# Pins of scripts\get-runtimes.ps1 (GPUOpen FidelityFX SDK signedbin).
$BasePins = @{
    $Loader   = 'E2191D3C0828BE45EB8AFFD4E3EC0378F2293ADC345B772A7170EDCF3B021ECB'
    $FrameGen = 'E6843252F58B0341A0D80F6A20BC0D840643EE95BC48C22CAC08745344577BB6'
}
$Models = [ordered]@{ full = 'exact'; lite = '4.1.2l-exact'; 'lite-fast' = '4.1.2l-lossy' }

function Get-Sha([string]$p) { (Get-FileHash -Algorithm SHA256 -LiteralPath $p).Hash.ToUpperInvariant() }

$BinDir = (Resolve-Path -LiteralPath $BinDir).Path
$baseDir = Join-Path $BinDir 'fsr'
$manifestPath = Join-Path $BinDir 'fsr-models.json'

function Test-Base {
    $bad = @()
    foreach ($name in $BasePins.Keys) {
        $p = Join-Path $baseDir $name
        if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { $bad += "$name missing in $baseDir"; continue }
        $h = Get-Sha $p
        if ($h -ne $BasePins[$name]) { $bad += "$name in $baseDir is $h, pinned $($BasePins[$name])" }
    }
    return $bad
}

function Invoke-Verify {
    $bad = @()
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) { return @("no manifest $manifestPath (run without -Verify first)") }
    $man = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
    foreach ($model in $Models.Keys) {
        $entry = $man.models.$model
        if (-not $entry) { $bad += "manifest has no model $model"; continue }
        $dir = Join-Path $BinDir "fsr-$model"
        foreach ($prop in $entry.files.PSObject.Properties) {
            $p = Join-Path $dir $prop.Name
            if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { $bad += "fsr-$model\$($prop.Name) missing"; continue }
            $h = Get-Sha $p
            if ($h -ne "$($prop.Value)".ToUpperInvariant()) { $bad += "fsr-$model\$($prop.Name) is $h, manifest $($prop.Value)" }
        }
        foreach ($need in @($Upscaler, $Loader, $FrameGen)) {
            if (-not (Test-Path -LiteralPath (Join-Path $dir $need) -PathType Leaf)) { $bad += "fsr-$model\$need missing" }
        }
        if ((Get-Sha (Join-Path $dir $Upscaler)) -eq (Get-Sha (Join-Path $baseDir $Upscaler))) { $bad += "fsr-$model upscaler is the stock one" }
    }
    return $bad
}

if ($Verify) {
    $bad = @(Test-Base) + @(Invoke-Verify)
    if ($bad.Count -eq 0) {
        $man = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
        foreach ($model in $Models.Keys) {
            Write-Host ("  fsr-{0}: upscaler {1} (from {2})" -f $model, $man.models.$model.files.$Upscaler, $man.models.$model.source)
        }
        Write-Host "PASS fsr-full and fsr-lite match fsr-models.json; bin\fsr loader/framegen match the pins" -ForegroundColor Green
        exit 0
    }
    foreach ($b in $bad) { Write-Host "  - $b" -ForegroundColor Yellow }
    Write-Host "FAIL fsr_models_bad=$($bad.Count)" -ForegroundColor Red
    exit 1
}

if ($Download) {
    if (-not $DownloadDir) { $DownloadDir = Join-Path ([IO.Path]::GetTempPath()) 'vodka-fsr4' }
    $u = [Uri]$ArchiveUrl
    if ($u.Scheme -ne 'https' -or $AllowedHosts -notcontains $u.Host) { throw "Refusing $ArchiveUrl" }
    New-Item -ItemType Directory -Force -Path $DownloadDir | Out-Null
    $ArchivePath = Join-Path $DownloadDir $ArchiveName
    if (-not (Test-Path -LiteralPath $ArchivePath) -or (Get-Sha $ArchivePath) -ne $ArchiveSha256) {
        Write-Host "Downloading $ArchiveUrl"
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        $part = "$ArchivePath.part"
        $resp = Invoke-WebRequest -Uri $ArchiveUrl -OutFile $part -UseBasicParsing -MaximumRedirection 5 -PassThru
        $final = $resp.BaseResponse.ResponseUri
        if ($final -and $AllowedHosts -notcontains $final.Host) { Remove-Item -LiteralPath $part -Force; throw "Redirected to a host not allowed: $($final.Host)" }
        Move-Item -LiteralPath $part -Destination $ArchivePath -Force
    }
}
if (-not $ArchivePath) { throw 'Give -ArchivePath (local .7z) or -Download.' }
$ArchivePath = (Resolve-Path -LiteralPath $ArchivePath).Path
$sha = Get-Sha $ArchivePath
if ($sha -ne $ArchiveSha256) { throw "SHA-256 of $ArchivePath is $sha, expected ${ArchiveSha256}: nothing was changed." }
Write-Host "archive OK: $ArchiveName ($sha)"

$baseBad = @(Test-Base)
if ($baseBad.Count) { throw ("bin\fsr does not match the pins (run scripts\get-runtimes.ps1 -Components FSR): " + ($baseBad -join '; ')) }

if (-not $Force -and (Test-Path -LiteralPath $manifestPath)) {
    $man = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
    if ("$($man.archiveSha256)".ToUpperInvariant() -eq $ArchiveSha256 -and @(Invoke-Verify).Count -eq 0) {
        Write-Host "fsr-full and fsr-lite are already provisioned from this archive (use -Force to redo)."
        exit 0
    }
}

$stage = Join-Path ([IO.Path]::GetTempPath()) ('vodka-fsr4-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage | Out-Null
try {
    $wanted = @('NOTICE.md') + @($Models.Values | ForEach-Object { "$_\$Upscaler" })
    if (Test-Path -LiteralPath $SevenZip -PathType Leaf) {
        & $SevenZip x "-o$stage" -y $ArchivePath @wanted | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "7-Zip failed ($LASTEXITCODE)" }
    } else {
        & tar.exe -xf $ArchivePath -C $stage
        if ($LASTEXITCODE -ne 0) { throw "tar.exe failed ($LASTEXITCODE); install 7-Zip or pass -SevenZip" }
    }
    $manifest = [ordered]@{
        archive = $ArchiveName; archiveSha256 = $ArchiveSha256; source = $ArchiveUrl
        created = (Get-Date).ToString('s'); models = [ordered]@{}
    }
    foreach ($model in $Models.Keys) {
        $src = Join-Path $stage "$($Models[$model])\$Upscaler"
        if (-not (Test-Path -LiteralPath $src -PathType Leaf)) { throw "The archive has no $($Models[$model])\$Upscaler" }
        $dest = Join-Path $BinDir "fsr-$model"
        $new = "$dest.new"
        if (Test-Path -LiteralPath $new) { Remove-Item -LiteralPath $new -Recurse -Force }
        New-Item -ItemType Directory -Path $new | Out-Null
        Copy-Item -LiteralPath $src -Destination (Join-Path $new $Upscaler)
        foreach ($name in $BasePins.Keys) { Copy-Item -LiteralPath (Join-Path $baseDir $name) -Destination (Join-Path $new $name) }
        $notice = Join-Path $stage 'NOTICE.md'
        if (Test-Path -LiteralPath $notice) { Copy-Item -LiteralPath $notice -Destination (Join-Path $new 'NOTICE.md') }
        $files = [ordered]@{}
        foreach ($f in Get-ChildItem -LiteralPath $new -File | Sort-Object Name) { $files[$f.Name] = Get-Sha $f.FullName }
        if (Test-Path -LiteralPath $dest) { Remove-Item -LiteralPath $dest -Recurse -Force }
        Rename-Item -LiteralPath $new -NewName (Split-Path $dest -Leaf)
        $manifest.models[$model] = [ordered]@{ source = $Models[$model]; files = $files }
        Write-Host ("  fsr-{0}: {1} <- {2}\{3}" -f $model, $files[$Upscaler], $Models[$model], $Upscaler)
    }
    ($manifest | ConvertTo-Json -Depth 5) | Set-Content -LiteralPath $manifestPath -Encoding UTF8
} finally {
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
}

$bad = @(Invoke-Verify)
if ($bad.Count) { foreach ($b in $bad) { Write-Host "  - $b" -ForegroundColor Yellow }; throw 'Provisioning did not verify.' }
Write-Host "PASS fsr-full and fsr-lite provisioned in $BinDir (manifest fsr-models.json)" -ForegroundColor Green
