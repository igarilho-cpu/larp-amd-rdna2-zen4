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
v5.6, always printed: ms/frame by band of draws (with -Baseline, against the other log in the same band), the
title fence wait counters (wake: the CPU slept for the card). v5.7: each band is split by whether the card was the
limit (submissions waited 2 ms a frame or more for it), and a hitch no part explains counts as sem_causa. From a log of launch.ps1 -CardTimes
(Teste-Noite.cmd): the graphics queue, idle gaps and RT builds by band of draws, and the Top 40, each entry
marked [shader-replace / RT] (bin\shader-replace has <hash>.*.dxil: our translator's passes do not touch it),
[traduzido larp-shader] (they do) or [camada] (the layer's own work). -From/-To (HH:mm:ss, the log's UTC clock)
keep one stretch of the run, such as the night.
.EXAMPLE
powershell -NoProfile -File scripts\analyze-playlog.ps1 -Log ..\..\jogar\Larp\logs\play.log -Baseline baseline-v53-A.log
.EXAMPLE
powershell -NoProfile -File scripts\analyze-playlog.ps1 -Log ..\..\jogar\Larp\logs\play-noite.log -From 02:45:00 -To 02:50:00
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
    [int]$SkipSeconds = 60,
    [string]$ShaderReplace = '',
    [string]$From = '',
    [string]$To = '',
    [ValidateRange(1, 200)][int]$Top = 40
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3
if ($Profile -eq 'zen3') { $ZeroSpill = $true }
if ($Compare -and -not $Baseline) { $Baseline = $Compare }

function Get-Median([double[]]$v) {
    if (-not $v -or $v.Count -eq 0) { return [double]::NaN }
    $s = @($v | Sort-Object); $n = $s.Count
    if ($n % 2) { return [double]$s[($n - 1) / 2] } else { return ([double]$s[$n / 2 - 1] + [double]$s[$n / 2]) / 2 }
}
function Get-Pct([double[]]$v, [double]$p) {
    if (-not $v -or $v.Count -eq 0) { return [double]::NaN }
    $s = @($v | Sort-Object)
    $i = [math]::Min($s.Count - 1, [math]::Max(0, [int][math]::Floor($p / 100 * ($s.Count - 1))))
    return [double]$s[$i]
}

# A report whose submissions waited this long a frame for the card: the card is the limit there.
$script:CardBoundMs = 2.0
# Bands of draws a frame: the same work compared with the same work.
$script:Bands = @(
    @{ Name = '200-2k'; Lo = 200; Hi = 2000 }, @{ Name = '2k-3k'; Lo = 2000; Hi = 3000 }, @{ Name = '3k-4k'; Lo = 3000; Hi = 4000 },
    @{ Name = '4k-5k'; Lo = 4000; Hi = 5000 }, @{ Name = '5k-6k'; Lo = 5000; Hi = 6000 }, @{ Name = '6k+'; Lo = 6000; Hi = [int]::MaxValue })
function Get-Band([int]$draws) {
    foreach ($b in $script:Bands) { if ($draws -ge $b.Lo -and $draws -lt $b.Hi) { return $b.Name } }
    return ''
}
$script:FromT = if ($From) { [timespan]::ParseExact($From, 'c', [Globalization.CultureInfo]::InvariantCulture) } else { $null }
$script:ToT = if ($To) { [timespan]::ParseExact($To, 'c', [Globalization.CultureInfo]::InvariantCulture) } else { $null }
function Test-InWindow($t) {
    if ($null -eq $script:FromT -and $null -eq $script:ToT) { return $true }
    if (-not $t) { return $false }
    $c = $t.TimeOfDay
    if ($null -ne $script:FromT -and $null -ne $script:ToT -and $script:FromT -gt $script:ToT) { return ($c -ge $script:FromT -or $c -le $script:ToT) }
    if ($null -ne $script:FromT -and $c -lt $script:FromT) { return $false }
    if ($null -ne $script:ToT -and $c -gt $script:ToT) { return $false }
    return $true
}
$script:CardHead = [regex]'per frame over (\d+) frames: graphics queue ([\d.]+) ms in \d+ kinds, compute queue ([\d.]+) ms in \d+ kinds, ([\d.]+) marks not taken'
$script:CardItem = [regex]'^(.+) ([\d.]+) \(([\d.]+), ([\d.]+)\)$'
# One LARP_CARD_TIMES report: the queues' sums, and per kind ms a frame, stretches a frame and the longest.
function Read-CardTimes([string]$line) {
    $h = $script:CardHead.Match($line)
    if (-not $h.Success) { return $null }
    $at = $line.IndexOf('the longest stretch in ms): ')
    $end = $line.IndexOf('; the draws of all pipelines by their last stage')
    $items = @()
    if ($at -ge 0) {
        $at += 'the longest stretch in ms): '.Length
        $text = if ($end -gt $at) { $line.Substring($at, $end - $at) } else { $line.Substring($at) }
        $items = @(foreach ($e in ($text -split '; ')) {
            $m = $script:CardItem.Match($e.Trim())
            if ($m.Success) { [pscustomobject]@{ Name = $m.Groups[1].Value; Ms = [double]$m.Groups[2].Value; N = [double]$m.Groups[3].Value; Longest = [double]$m.Groups[4].Value } }
        })
    }
    return [pscustomobject]@{ Frames = [double]$h.Groups[1].Value; Graphics = [double]$h.Groups[2].Value; Compute = [double]$h.Groups[3].Value; Full = [double]$h.Groups[4].Value; Items = $items }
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
        Band = @{}; Kinds = @{}; CardReports = 0; CardFrames = 0.0; FenceFirst = $null; FenceLast = $null
    }
    $band = ''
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
        # (errors, removals and the build are the whole run's; what follows is the window's)
        if (-not (Test-InWindow $t)) { $band = ''; continue }
        $f = $fpsRx.Match($line)
        if ($f.Success -and $line -match 'larp_gpu::host' -and $late) {
            $dm = [regex]::Match($line, '(\d+)\s+draws/frame')
            if (-not $dm.Success -or [int]$dm.Groups[1].Value -ge 200) {
                $r.Fps.Add([double]$f.Groups[1].Value)
            }
            $band = if ($dm.Success) { Get-Band ([int]$dm.Groups[1].Value) } else { '' }
            if ($band) {
                if (-not $r.Band.ContainsKey($band)) { $r.Band[$band] = [pscustomobject]@{ N = 0; Ms = 0.0; Draws = 0.0; CardN = 0; Graphics = 0.0; Compute = 0.0; Unsent = 0.0; Between = 0.0; Rt = 0.0; LimN = 0; LimMs = 0.0 } }
                $b = $r.Band[$band]; $b.N++; $b.Ms += [double]$f.Groups[2].Value; $b.Draws += [double]$dm.Groups[1].Value
                # "N ms on the GPU" is the time submissions stood waiting for the card to land a flight.
                $gw = [regex]::Match($line, '([\d.]+) ms on the GPU')
                if ($gw.Success -and [double]$gw.Groups[1].Value -ge $script:CardBoundMs) { $b.LimN++; $b.LimMs += [double]$f.Groups[2].Value }
            }
            continue
        }
        if ($line -match "the card's time by what ran") {
            # It follows the frame line it belongs to: the same band.
            $c = Read-CardTimes $line
            if ($c -and $band) {
                $r.CardReports++; $r.CardFrames += $c.Frames
                $b = $r.Band[$band]; $b.CardN++; $b.Graphics += $c.Graphics; $b.Compute += $c.Compute
                foreach ($i in $c.Items) {
                    if ($i.Name -ceq 'between lists') { $b.Between += $i.Ms }
                    elseif ($i.Name -ceq 'between lists: a submission not yet sent') { $b.Unsent += $i.Ms }
                    elseif ($i.Name -match '^\[?layer: ray-tracing structure builds') { $b.Rt += $i.Ms }
                    if ($i.Name -clike 'between lists*') { continue }
                    if (-not $r.Kinds.ContainsKey($i.Name)) { $r.Kinds[$i.Name] = [pscustomobject]@{ Name = $i.Name; Sum = 0.0; Longest = 0.0; N = 0.0 } }
                    $k = $r.Kinds[$i.Name]; $k.Sum += $i.Ms * $c.Frames; $k.N += $i.N * $c.Frames
                    if ($i.Longest -gt $k.Longest) { $k.Longest = $i.Longest }
                }
            }
            continue
        }
        if ($line -match 'title fence wait counters') {
            $w = @{}
            foreach ($m in $kv.Matches($line)) { $w[$m.Groups[1].Value] = $m.Groups[2].Value }
            $now = [pscustomobject]@{ Fast = [double]$w['fast_hits']; Wake = [double]$w['wake_hits']; Timeouts = [double]$w['timeouts'] }
            if (-not $r.FenceFirst) { $r.FenceFirst = $now }
            $r.FenceLast = $now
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
            # A part under 40% of the interval explains nothing. The title's own wait for the card
            # (title_fence_ms, v5.7) goes last: it also covers what the parts above held back.
            if ($vals.ContainsKey('dt_ms') -and $bestV -lt 0.4 * [double]$vals['dt_ms']) {
                $fence = if ($vals.ContainsKey('title_fence_ms')) { [double]$vals['title_fence_ms'] } else { 0.0 }
                $best = if ($fence -ge 0.4 * [double]$vals['dt_ms']) { 'title_fence_ms' } else { 'sem_causa' }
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
    $gpuDom = [int]$r.Dominant['gpu_wait_ms'] + [int]$r.Dominant['title_fence_ms']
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

function Write-Bands($r, $base) {
    $rows = @($script:Bands | Where-Object { $r.Band.ContainsKey($_.Name) })
    if (-not $rows.Count) { return }
    Write-Host ('   ms/frame por faixa de draws' + $(if ($base) { ' (contra a base, na mesma faixa)' } else { '' }) + ':')
    foreach ($row in $rows) {
        $b = $r.Band[$row.Name]; $ms = $b.Ms / $b.N
        $s = "     {0,-7} {1,6:n1} ms  ({2,5:n1} fps, {3} amostras, {4:n0} draws)" -f $row.Name, $ms, (1000 / $ms), $b.N, ($b.Draws / $b.N)
        if ($base -and $base.Band.ContainsKey($row.Name)) {
            $bb = $base.Band[$row.Name]; $bms = $bb.Ms / $bb.N
            $s += "   base {0:n1} ms ({1} amostras)  {2:+0.0;-0.0;0.0}%" -f $bms, $bb.N, (100 * ($ms - $bms) / $bms)
        }
        if ($b.CardN) { $s += "   | GPU: fila grafica {0:n1} ms, compute {1:n1}, ociosa (nada enviado) {2:n1}, entre listas {3:n1}, montagem de RT {4:n2}" -f ($b.Graphics / $b.CardN), ($b.Compute / $b.CardN), ($b.Unsent / $b.CardN), ($b.Between / $b.CardN), ($b.Rt / $b.CardN) }
        Write-Host $s
        if ($b.LimN) {
            $lim = $b.LimMs / $b.LimN
            $rest = if ($b.N -gt $b.LimN) { "placa folgada {0:n1} ms ({1})" -f (($b.Ms - $b.LimMs) / ($b.N - $b.LimN)), ($b.N - $b.LimN) } else { 'nenhuma com a placa folgada' }
            Write-Host ("               placa no limite {0:n1} ms ({1})  |  {2}" -f $lim, $b.LimN, $rest)
        }
    }
    if ($r.FenceFirst -and $r.FenceLast -and -not [object]::ReferenceEquals($r.FenceFirst, $r.FenceLast)) {
        $fast = $r.FenceLast.Fast - $r.FenceFirst.Fast; $wake = $r.FenceLast.Wake - $r.FenceFirst.Wake
        $share = if ($fast + $wake -gt 0) { 100 * $wake / ($fast + $wake) } else { 0 }
        Write-Host ("   espera do jogo pela GPU: wake {0:n0}, fast {1:n0} ({2:n0}% dormindo: quanto maior, mais limitado pela GPU), timeouts {3:n0}" -f $wake, $fast, $share, ($r.FenceLast.Timeouts - $r.FenceFirst.Timeouts))
    }
}

function Write-CardTop($r, [string]$dir, [int]$n) {
    if (-not $r.CardReports) {
        Write-Host '   tempo por shader: sem dados (o log nao e do Teste-Noite.cmd / launch.ps1 -CardTimes)'
        return
    }
    $replaced = @{}
    if ($dir -and (Test-Path -LiteralPath $dir)) {
        foreach ($f in Get-ChildItem -LiteralPath $dir -Filter '*.dxil' -File) { $replaced[$f.Name.Split('.')[0].ToLowerInvariant()] = $true }
    }
    $sum = @{ '[shader-replace / RT]' = 0.0; '[traduzido larp-shader]' = 0.0; '[camada]' = 0.0 }
    $rows = foreach ($k in $r.Kinds.Values) {
        $hashes = @([regex]::Matches($k.Name, '\b[0-9a-f]{16}\b') | ForEach-Object { $_.Value })
        $tag = if (-not $hashes.Count) { '[camada]' } elseif (@($hashes | Where-Object { $replaced.ContainsKey($_) }).Count) { '[shader-replace / RT]' } else { '[traduzido larp-shader]' }
        $ms = $k.Sum / $r.CardFrames
        $sum[$tag] += $ms
        [pscustomobject]@{ Ms = $ms; Tag = $tag; N = $k.N / $r.CardFrames; Longest = $k.Longest; Name = $k.Name }
    }
    Write-Host ("   Top {0} da placa, ms por quadro ({1} relatorios, {2:n0} quadros; so entra o que esteve entre os 40 mais pesados de cada relatorio):" -f $n, $r.CardReports, $r.CardFrames)
    if (-not $replaced.Count) { Write-Host "   AVISO: shader-replace nao encontrado em '$dir': a separacao abaixo nao vale (use -ShaderReplace)" -ForegroundColor Yellow }
    $i = 0
    foreach ($row in ($rows | Sort-Object Ms -Descending | Select-Object -First $n)) {
        $i++
        Write-Host ("     {0,2}. {1,7:n3} ms  {2,-24} {3}  ({4:n1}x por quadro, pior {5:n2} ms)" -f $i, $row.Ms, $row.Tag, $row.Name, $row.N, $row.Longest)
    }
    Write-Host ("   soma: shader-replace / RT {0:n2} ms, traduzido larp-shader {1:n2} ms, camada {2:n2} ms" -f $sum['[shader-replace / RT]'], $sum['[traduzido larp-shader]'], $sum['[camada]'])
}

# bin\shader-replace: the install the log is in, else this workspace's.
if (-not $ShaderReplace) {
    $logDir = Split-Path (Resolve-Path -LiteralPath $Log).Path -Parent
    foreach ($c in @((Join-Path $logDir '..\bin\shader-replace'), (Join-Path $PSScriptRoot '..\..\..\jogar\Larp\bin\shader-replace'))) {
        if (Test-Path -LiteralPath $c) { $ShaderReplace = (Resolve-Path -LiteralPath $c).Path; break }
    }
}
if ($From -or $To) { Write-Host ("janela: {0} a {1} (relogio do log, UTC)" -f $(if ($From) { $From } else { 'inicio' }), $(if ($To) { $To } else { 'fim' })) }
$cur = Read-PlayLog (Resolve-Path -LiteralPath $Log).Path
Write-Report $cur 'log'
$base = $null
if (-not $Baseline) { Write-Bands $cur $null }
$fail = New-Object 'System.Collections.Generic.List[string]'
if ($cur.Errors -gt 0) { $fail.Add("ERROR lines: $($cur.Errors)") }
if ($cur.Removed -gt 0) { $fail.Add("device removed/TDR markers: $($cur.Removed)") }
if ($cur.Unique.Count -gt 0) { $fail.Add("unknown settings keys: $($cur.Unique.Count)") }

if ($Baseline) {
    $base = Read-PlayLog (Resolve-Path -LiteralPath $Baseline).Path
    Write-Report $base 'baseline'
    Write-Host '== por faixa de draws'
    Write-Bands $cur $base
    if ($cur.FpsMean -and $base.FpsMean) {
        $d = 100.0 * ($cur.FpsMean - $base.FpsMean) / $base.FpsMean
        Write-Host ("== delta: FPS mean {0:+0.0;-0.0}%  hitches {1} -> {2}  prep-dominant {3:n0}% -> {4:n0}%" -f $d, $base.Hitches, $cur.Hitches, $base.PrepShare, $cur.PrepShare)
        if ($d -lt -$FpsTolerancePct) { $fail.Add(("FPS mean {0:n1}% below baseline (tolerance {1}%)" -f $d, $FpsTolerancePct)) }
    }
    if ($base.Hitches -gt 0 -and $cur.Hitches -gt $base.Hitches * (1 + $HitchTolerancePct / 100)) {
        $fail.Add("hitches $($cur.Hitches) > baseline $($base.Hitches) + $HitchTolerancePct%")
    }
}
Write-CardTop $cur $ShaderReplace $Top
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
