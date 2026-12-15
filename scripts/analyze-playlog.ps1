<#
.SYNOPSIS
Silicon-Limit v5.4 gate G-PLAY: reads a play.log and reports FPS, hitches, card memory and config
problems, optionally against a baseline log, with PASS/FAIL.
.DESCRIPTION
Parsed from the log (ANSI colours stripped):
  "<fps> fps, <ms> ms/frame"            every ~5 s: mean, p5 (a 5-second-window low), min
  "hitch: frame interval exceeded"      count, dt median/p90/max, dominant component
  "card memory summary"                 card_mb vs target/budget, free_in_layer_heaps_mb, Copies, level, no_room
  "unknown key"                          settings.ini keys the build ignores
  ERROR lines, device-removed/TDR markers, the fsr4_model and LARP_MIP_BIAS lines, VODKA-BUILD-ID
Always required for PASS: 0 ERROR, 0 device removed, 0 unknown keys.
With -Baseline: mean FPS >= baseline - FpsTolerancePct %, hitches <= baseline + HitchTolerancePct %.
With -ZeroSpill (profile B gate): card_mb <= target in >= 95 % of summaries, median level <= 1,
median free_in_layer_heaps_mb <= 250, median Copies <= 450.
.EXAMPLE
powershell -NoProfile -File scripts\analyze-playlog.ps1 -Log ..\..\jogar\Larp\logs\play.log -Baseline baseline-v53-A.log
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Log,
    [string]$Baseline,
    [string]$Compare,
    [ValidateSet('', 'zen4', 'zen3')][string]$Profile = '',
    [switch]$ZeroSpill,
    [double]$FpsTolerancePct = 2,
    [double]$HitchTolerancePct = 5,
    [int]$SkipSeconds = 60
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3
if ($Profile -eq 'zen3') { $ZeroSpill = $true }
if ($Compare -and -not $Baseline) { $Baseline = $Compare }

function Get-Median([double[]]$v) {
    if (-not $v -or $v.Count -eq 0) { return [double]::NaN }
    $s = $v | Sort-Object; $n = $s.Count
    if ($n % 2) { return [double]$s[($n - 1) / 2] } else { return ([double]$s[$n / 2 - 1] + [double]$s[$n / 2]) / 2 }
}
function Get-Pct([double[]]$v, [double]$p) {
    if (-not $v -or $v.Count -eq 0) { return [double]::NaN }
    $s = $v | Sort-Object
    $i = [math]::Min($s.Count - 1, [math]::Max(0, [int][math]::Floor($p / 100 * ($s.Count - 1))))
    return [double]$s[$i]
}

function Read-PlayLog([string]$path) {
    $ansi = [regex]"\x1b\[[0-9;]*m"
    $kv = [regex]'(\w+)=("[^"]*"|\S+)'
    $tsRx = [regex]'^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?)Z'
    $fpsRx = [regex]'\s([\d.]+) fps, ([\d.]+) ms/frame'
    $r = [ordered]@{
        Path = $path; Build = ''; Fsr4 = ''; MipBias = ''; FsrLoader = ''
        Fps = New-Object 'System.Collections.Generic.List[double]'
        HitchDt = New-Object 'System.Collections.Generic.List[double]'
        GpuWait = New-Object 'System.Collections.Generic.List[double]'
        Dominant = @{}; Hitches = 0; Freezes500 = 0; MaxFreezeMs = 0.0
        Card = New-Object 'System.Collections.Generic.List[double]'
        Target = New-Object 'System.Collections.Generic.List[double]'
        Budget = New-Object 'System.Collections.Generic.List[double]'
        Free = New-Object 'System.Collections.Generic.List[double]'
        Copies = New-Object 'System.Collections.Generic.List[double]'
        Level = New-Object 'System.Collections.Generic.List[double]'
        NoRoom = New-Object 'System.Collections.Generic.List[double]'
        Unknown = New-Object 'System.Collections.Generic.List[string]'
        Errors = 0; Warns = 0; Removed = 0
    }
    $start = $null
    $parts = @('prep_ms', 'pre_prep_ms', 'gpu_wait_ms', 'thin_wait_ms', 'present_ms', 'pso_wait_ms', 'heapfeed_ms', 'frame_wait_ms', 'dlssfg_ms', 'reflex_ms')
    foreach ($raw in [IO.File]::ReadLines($path)) {
        $line = $ansi.Replace($raw, '')
        $t = $null
        $tm = $tsRx.Match($line)
        if ($tm.Success) {
            $t = [datetime]::Parse($tm.Groups[1].Value, [Globalization.CultureInfo]::InvariantCulture)
            if (-not $start) { $start = $t }
        }
        $late = ($t -and $start -and ($t - $start).TotalSeconds -ge $SkipSeconds)
        if ($line -cmatch ' ERROR ') { $r.Errors++ }
        if ($line -cmatch ' WARN ') { $r.Warns++ }
        if ($line -match '887A0006|887A0005|DEVICE_REMOVED|device removed|device was removed|TDR') { $r.Removed++ }
        if ($line -match 'VODKA-BUILD-ID:([^;\s]+)') { $r.Build = $Matches[1] }
        if ($line -match 'fsr4_model') { $r.Fsr4 = $line.Trim() }
        if ($line -match 'LARP_MIP_BIAS:') { $r.MipBias = ($line -replace '^.*LARP_MIP_BIAS:', 'LARP_MIP_BIAS:').Trim() }
        if ($line -match 'FidelityFX loader') { $r.FsrLoader = ($line -replace '^.*?FSR:', 'FSR:').Trim() }
        if ($line -match 'unknown key `([^`]+)`') { $r.Unknown.Add($Matches[1]) }
        $f = $fpsRx.Match($line)
        if ($f.Success -and $line -match 'larp_gpu::host' -and $late) {
            $dm = [regex]::Match($line, '(\d+)\s+draws/frame')
            if (-not $dm.Success -or [int]$dm.Groups[1].Value -ge 200) {
                $r.Fps.Add([double]$f.Groups[1].Value)
            }
            continue
        }
        if ($line -match 'hitch: frame interval exceeded') {
            $r.Hitches++
            $vals = @{}
            foreach ($m in $kv.Matches($line)) { $vals[$m.Groups[1].Value] = $m.Groups[2].Value }
            if ($vals.ContainsKey('dt_ms')) {
                $dtv = [double]$vals['dt_ms']
                $r.HitchDt.Add($dtv)
                if ($dtv -ge 500.0) {
                    $r.Freezes500++
                    if ($dtv -gt $r.MaxFreezeMs) { $r.MaxFreezeMs = $dtv }
                }
            }
            if ($vals.ContainsKey('gpu_wait_ms')) { $r.GpuWait.Add([double]$vals['gpu_wait_ms']) }
            $best = ''; $bestV = -1.0
            foreach ($p in $parts) {
                if ($vals.ContainsKey($p) -and [double]$vals[$p] -gt $bestV) { $bestV = [double]$vals[$p]; $best = $p }
            }
            if ($best) { $r.Dominant[$best] = 1 + [int]($r.Dominant[$best]) }
            continue
        }
        if ($line -match 'card memory summary') {
            $vals = @{}
            foreach ($m in $kv.Matches($line)) { $vals[$m.Groups[1].Value] = $m.Groups[2].Value }
            if ($vals.ContainsKey('card_mb')) { $r.Card.Add([double]$vals['card_mb']) }
            if ($vals.ContainsKey('target_mb')) { $r.Target.Add([double]$vals['target_mb']) }
            if ($vals.ContainsKey('budget_mb')) { $r.Budget.Add([double]$vals['budget_mb']) }
            if ($vals.ContainsKey('free_in_layer_heaps_mb')) { $r.Free.Add([double]$vals['free_in_layer_heaps_mb']) }
            if ($vals.ContainsKey('level')) { $r.Level.Add([double]$vals['level']) }
            if ($vals.ContainsKey('no_room')) { $r.NoRoom.Add([double]$vals['no_room']) }
            $c = [regex]::Match($line, 'Copies (\d+)')
            $r.Copies.Add($(if ($c.Success) { [double]$c.Groups[1].Value } else { 0.0 }))
        }
    }
    $r.Unique = @($r.Unknown | Sort-Object -Unique)
    $under = 0
    for ($i = 0; $i -lt [math]::Min($r.Card.Count, $r.Target.Count); $i++) { if ($r.Card[$i] -le $r.Target[$i]) { $under++ } }
    $over = 0
    for ($i = 0; $i -lt [math]::Min($r.Card.Count, $r.Budget.Count); $i++) { if ($r.Card[$i] -gt $r.Budget[$i]) { $over++ } }
    $r.UnderTargetPct = if ($r.Card.Count) { 100.0 * $under / $r.Card.Count } else { [double]::NaN }
    $r.OverBudget = $over
    $prep = [int]$r.Dominant['prep_ms']
    $gpuDom = [int]$r.Dominant['gpu_wait_ms']
    $r.PrepShare = if ($r.Hitches) { 100.0 * $prep / $r.Hitches } else { 0.0 }
    $r.GpuShare = if ($r.Hitches) { 100.0 * $gpuDom / $r.Hitches } else { 0.0 }
    $r.GpuWaitMean = if ($r.GpuWait.Count) { ($r.GpuWait | Measure-Object -Average).Average } else { 0.0 }
    return [pscustomobject]$r
}

function Write-Report($r, [string]$label) {
    Write-Host "== $label : $($r.Path)"
    Write-Host "   build: $($r.Build)"
    if ($r.FsrLoader) { Write-Host "   $($r.FsrLoader)" }
    if ($r.Fsr4) { Write-Host "   $($r.Fsr4)" }
    if ($r.MipBias) { Write-Host "   $($r.MipBias)" }
    $fps = [double[]]$r.Fps.ToArray()
    $mean = if ($fps.Count) { ($fps | Measure-Object -Average).Average } else { [double]::NaN }
    $r | Add-Member -NotePropertyName FpsMean -NotePropertyValue $mean -Force
    Write-Host ("   FPS (after {0}s, {1} samples of ~5s): mean {2:n1}  p5 {3:n1}  min {4:n1}" -f $SkipSeconds, $fps.Count, $mean, (Get-Pct $fps 5), ($(if ($fps.Count) { ($fps | Measure-Object -Minimum).Minimum } else { [double]::NaN })))
    $dt = [double[]]$r.HitchDt.ToArray()
    Write-Host ("   hitches: {0}  dt median {1:n1} ms  p90 {2:n1}  max {3:n1}  prep-dominant {4:n0}%  gpu-dominant {5:n0}% (gpu_wait mean {6:n1} ms)  freezes>=500ms: {7} (max {8:n0} ms)" -f $r.Hitches, (Get-Median $dt), (Get-Pct $dt 90), ($(if ($dt.Count) { ($dt | Measure-Object -Maximum).Maximum } else { [double]::NaN })), $r.PrepShare, $r.GpuShare, $r.GpuWaitMean, $r.Freezes500, $r.MaxFreezeMs)
    if ($r.Dominant.Count) {
        Write-Host ("   dominant: " + (($r.Dominant.GetEnumerator() | Sort-Object Value -Descending | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join ', '))
    }
    if ($r.Card.Count) {
        Write-Host ("   memory ({0} summaries): card median {1:n0} MB (target {2:n0}, budget {3:n0}); card<=target {4:n0}%; over budget {5}" -f $r.Card.Count, (Get-Median $r.Card.ToArray()), (Get-Median $r.Target.ToArray()), (Get-Median $r.Budget.ToArray()), $r.UnderTargetPct, $r.OverBudget)
        Write-Host ("   free_in_layer_heaps median {0:n0} MB (max {1:n0}); Copies median {2:n0} MB (max {3:n0}); level median {4}; no_room median {5:n0}" -f (Get-Median $r.Free.ToArray()), ($r.Free | Measure-Object -Maximum).Maximum, (Get-Median $r.Copies.ToArray()), ($r.Copies | Measure-Object -Maximum).Maximum, (Get-Median $r.Level.ToArray()), (Get-Median $r.NoRoom.ToArray()))
    }
    Write-Host ("   WARN {0}  ERROR {1}  device-removed {2}  unknown keys {3}{4}" -f $r.Warns, $r.Errors, $r.Removed, $r.Unique.Count, $(if ($r.Unique.Count) { ': ' + ($r.Unique -join ', ') } else { '' }))
}

$cur = Read-PlayLog (Resolve-Path -LiteralPath $Log).Path
Write-Report $cur 'log'
$fail = New-Object 'System.Collections.Generic.List[string]'
if ($cur.Errors -gt 0) { $fail.Add("ERROR lines: $($cur.Errors)") }
if ($cur.Removed -gt 0) { $fail.Add("device removed/TDR markers: $($cur.Removed)") }
if ($cur.Unique.Count -gt 0) { $fail.Add("unknown settings keys: $($cur.Unique.Count)") }

if ($Baseline) {
    $base = Read-PlayLog (Resolve-Path -LiteralPath $Baseline).Path
    Write-Report $base 'baseline'
    if ($cur.FpsMean -and $base.FpsMean) {
        $d = 100.0 * ($cur.FpsMean - $base.FpsMean) / $base.FpsMean
        Write-Host ("== delta: FPS mean {0:+0.0;-0.0}%  hitches {1} -> {2}  prep-dominant {3:n0}% -> {4:n0}%" -f $d, $base.Hitches, $cur.Hitches, $base.PrepShare, $cur.PrepShare)
        if ($d -lt -$FpsTolerancePct) { $fail.Add(("FPS mean {0:n1}% below baseline (tolerance {1}%)" -f $d, $FpsTolerancePct)) }
    }
    if ($base.Hitches -gt 0 -and $cur.Hitches -gt $base.Hitches * (1 + $HitchTolerancePct / 100)) {
        $fail.Add("hitches $($cur.Hitches) > baseline $($base.Hitches) + $HitchTolerancePct%")
    }
}
if ($ZeroSpill) {
    if (-not ($cur.UnderTargetPct -ge 95)) { $fail.Add(("card<=target in {0:n0}% of summaries (need >= 95%)" -f $cur.UnderTargetPct)) }
    if (-not ((Get-Median $cur.Level.ToArray()) -le 1)) { $fail.Add("median pressure level > 1") }
    if (-not ((Get-Median $cur.Free.ToArray()) -le 250)) { $fail.Add("median free_in_layer_heaps_mb > 250") }
    if (-not ((Get-Median $cur.Copies.ToArray()) -le 450)) { $fail.Add("median Copies > 450 MB") }
}
if ($fail.Count -eq 0) {
    Write-Host 'PASS' -ForegroundColor Green
    exit 0
}
Write-Host ('FAIL: ' + ($fail -join '; ')) -ForegroundColor Red
exit 1
