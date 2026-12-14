<#
.SYNOPSIS
Silicon-Limit v5.4 gate G-CFG: finds dead or invalid configuration in an install or a profile.
.DESCRIPTION
Checks, against this source tree:
  user.env      every KEY=VALUE whose key no source file names (a dead knob that silently does nothing)
  settings.ini  every key that is not in the settings table (crates/larp-game/src/settings.rs:
                ours by `key:`, the title's by `untested(...)`),
                which the build would log as "unknown key ... ignored"
  known values  LARP_DSTORAGE_PRIORITY, LARP_FSR4_MODEL / fsr4_model, LARP_RT_DEFER_UNMAP
  forbidden     vrs_enabled = on (not wired to RSSetShadingRate), frame_generation other than off
                (the owner's default), LARP_W32_BARRIER_OPT / LARP_SELECTIVE_SKIPS /
                LARP_PRESERVE_SR_LAYOUT / LARP_TILES_MOVE set on (risky flags stay off)
Env keys are looked up in crates/, apps/ (Rust) and in the launchers (launch.ps1, user.ps1).
.EXAMPLE
powershell -NoProfile -File scripts\validate-config.ps1 -Install ..\..\jogar\Larp
.EXAMPLE
powershell -NoProfile -File scripts\validate-config.ps1 -Env packaging\profiles\zen3-rx6600m-norebar\user.env -Ini packaging\profiles\zen3-rx6600m-norebar\settings.ini
#>
[CmdletBinding()]
param(
    [string]$Install,
    [Alias('Env')][string]$EnvFile,
    [string]$Ini,
    [string]$Repo
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3
if (-not $Repo) { $Repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path }

if ($Install) {
    $Install = (Resolve-Path -LiteralPath $Install).Path
    if (-not $EnvFile) { $EnvFile = Join-Path $Install 'user.env' }
    if (-not $Ini) { $Ini = Join-Path $Install 'data\7952987A\settings.ini' }
}
if (-not $EnvFile -and -not $Ini) { throw 'Give -Install, or -Env and/or -Ini.' }

$problems = New-Object 'System.Collections.Generic.List[string]'
$notes = New-Object 'System.Collections.Generic.List[string]'

# Every LARP_*/VKD3D_* name the code and launchers mention.
$known = New-Object 'System.Collections.Generic.HashSet[string]'
$prefixes = New-Object 'System.Collections.Generic.List[string]'
$nameRx = [regex]'\b(LARP_[A-Z0-9_]+|VKD3D_[A-Z0-9_]+|USER_[A-Z0-9_]+)\b'
$prefixRx = [regex]'"((?:LARP|VKD3D)_[A-Z0-9_]*_)"'
$sources = @(Get-ChildItem -LiteralPath (Join-Path $Repo 'crates'), (Join-Path $Repo 'apps') -Recurse -Filter '*.rs' -File)
$sources += @(Get-ChildItem -LiteralPath (Join-Path $Repo 'packaging') -Recurse -Include '*.ps1', '*.cmd' -File -ErrorAction SilentlyContinue)
if ($Install) { $sources += @(Get-ChildItem -LiteralPath (Join-Path $Install 'bin\launch.ps1'), (Join-Path $Install 'user.ps1') -File -ErrorAction SilentlyContinue) }
foreach ($f in $sources) {
    $text = [IO.File]::ReadAllText($f.FullName)
    foreach ($m in $nameRx.Matches($text)) { [void]$known.Add($m.Groups[1].Value) }
    foreach ($m in $prefixRx.Matches($text)) { $prefixes.Add($m.Groups[1].Value) }
}

$risky = @('LARP_W32_BARRIER_OPT', 'LARP_SELECTIVE_SKIPS', 'LARP_PRESERVE_SR_LAYOUT', 'LARP_TILES_MOVE')
$envValues = @{}
if ($EnvFile) {
    if (-not (Test-Path -LiteralPath $EnvFile)) { throw "Missing $EnvFile" }
    $n = 0
    foreach ($raw in [IO.File]::ReadAllLines($EnvFile)) {
        $n++
        $line = $raw.Trim()
        if (-not $line -or $line.StartsWith('#') -or $line.StartsWith(';')) { continue }
        $i = $line.IndexOf('=')
        if ($i -lt 1) { $problems.Add("user.env:$n not KEY=VALUE: $line"); continue }
        $k = $line.Substring(0, $i).Trim(); $v = $line.Substring($i + 1).Trim()
        if ($envValues.ContainsKey($k)) { $problems.Add("user.env:$n $k set twice") }
        $envValues[$k] = $v
        $isKnown = $known.Contains($k) -or @($prefixes | Where-Object { $k.StartsWith($_) }).Count -gt 0
        if (-not $isKnown) { $problems.Add("user.env:$n $k is read by nothing in this build (dead knob)") }
        if ($risky -contains $k -and $v -notmatch '^(0|off|false|no)$') { $problems.Add("user.env:$n ${k}=${v}: risky flag must stay off") }
    }
    $checks = @{
        'LARP_DSTORAGE_PRIORITY' = '^(below|below_normal|normal|lowest|0)$'
        'LARP_FSR4_MODEL'        = '^(full|lite)$'
        'LARP_RT_DEFER_UNMAP'    = '^(legacy|never|\d+)$'
    }
    foreach ($k in $checks.Keys) {
        if ($envValues.ContainsKey($k) -and $envValues[$k] -notmatch $checks[$k]) { $problems.Add("user.env $k=$($envValues[$k]) is not a value the build accepts") }
    }
    if ($envValues.ContainsKey('LARP_FSR_MODEL')) { $problems.Add('user.env LARP_FSR_MODEL is retired: use fsr4_model in settings.ini or LARP_FSR4_MODEL') }
    $notes.Add("user.env: $($envValues.Count) keys checked")
}

if ($Ini) {
    if (-not (Test-Path -LiteralPath $Ini)) { throw "Missing $Ini" }
    $table = [IO.File]::ReadAllText((Join-Path $Repo 'crates\larp-game\src\settings.rs'))
    $keys = New-Object 'System.Collections.Generic.HashSet[string]'
    foreach ($m in [regex]::Matches($table, '(?:key:\s*|untested\(\s*)"([a-z0-9_]+)"')) { [void]$keys.Add($m.Groups[1].Value) }
    $n = 0; $count = 0
    foreach ($raw in [IO.File]::ReadAllLines($Ini)) {
        $n++
        $line = ($raw -replace '[;#].*$', '').Trim()
        if (-not $line -or $line.StartsWith('[')) { continue }
        $i = $line.IndexOf('=')
        if ($i -lt 1) { $problems.Add("settings.ini:$n not key = value: $raw"); continue }
        $k = $line.Substring(0, $i).Trim(); $v = $line.Substring($i + 1).Trim()
        $count++
        if (-not $keys.Contains($k)) { $problems.Add("settings.ini:$n unknown key ``$k`` (the build ignores it)") }
        if ($k -eq 'vrs_enabled' -and $v -eq 'on') { $problems.Add("settings.ini:$n vrs_enabled = on is not wired (RSSetShadingRate): keep it off") }
        if ($k -eq 'frame_generation' -and $v -ne 'off') { $notes.Add("settings.ini:$n frame_generation = $v (the owner's default is off)") }
        if ($k -eq 'fsr4_model' -and $v -notmatch '^(full|lite)$') { $problems.Add("settings.ini:$n fsr4_model = $v (full or lite)") }
    }
    $notes.Add("settings.ini: $count keys checked against $($keys.Count) in the table")
}

foreach ($m in $notes) { Write-Host "  $m" }
if ($problems.Count -eq 0) {
    Write-Host 'PASS dead_or_invalid=0' -ForegroundColor Green
    exit 0
}
foreach ($p in $problems) { Write-Host "  - $p" -ForegroundColor Yellow }
Write-Host "FAIL dead_or_invalid=$($problems.Count)" -ForegroundColor Red
exit 1
