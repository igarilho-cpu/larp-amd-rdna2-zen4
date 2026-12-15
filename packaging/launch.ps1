# Starts the game with the program in this folder, in its window, and waits for it to end. Started by
# series-x.cmd (the game sees an Xbox Series X) and series-s.cmd (which passes -SeriesS); both hand on
# -Intro, which keeps the game's intro video.
#
# The game's folder is read from game-dir.txt (configure.cmd writes it), the frame-rate cap and the
# stream budget from options.ini, both in the package's folder, at each launch. The shader cache, the
# game's saves and settings, and the log stay there too: cache\, data\, logs\play.log (written anew at
# each launch).
#
# Silicon-Limit v5.4 (packaging\launch.ps1, both profiles): the FSR 4 model is settings.ini's `fsr4_model`
# (full | lite, F10, next start), resolved by larp.exe to bin\fsr-full / bin\fsr-lite with bin\fsr as the
# fallback. USER_FSR_MODEL (v5.1.2 shortcuts) is still mapped to LARP_FSR4_MODEL, with a warning.
#
# -CardTimes (v5.6, Teste-Noite.cmd): the log says which shaders take the card's time (LARP_CARD_TIMES=1,
# the heaviest forty behind each frame line). It costs a little: only for a measuring run.
param([switch]$Intro, [switch]$SeriesS, [string]$Exe = 'larp.exe', [string]$Log = '', [switch]$CardTimes)
$ErrorActionPreference = 'Stop'
$bin = $PSScriptRoot
$here = Split-Path -Parent $bin

$gameFile = Join-Path $here 'game-dir.txt'
if (-not (Test-Path $gameFile)) { throw 'no game-dir.txt: run configure.cmd first' }
$gameDir = (Get-Content $gameFile -TotalCount 1).Trim()
$title = Join-Path $gameDir 'game_scarlett_master.exe'
if (-not (Test-Path $title)) { throw "no game at ${title}: run configure.cmd again" }

# options.ini: `key = value` lines, `;` starts a comment. A key left out keeps the value below.
$ini = Join-Path $here 'options.ini'
$opt = @{ frame_rate = '60'; stream_budget = 'default'; fsr_fg_version = 'default' }
if (Test-Path $ini) {
    foreach ($line in Get-Content $ini) {
        $t = ($line -replace '[;#].*$', '').Trim()
        if (-not $t) { continue }
        $k, $v = $t -split '=', 2 | ForEach-Object { $_.Trim().ToLowerInvariant() }
        # A key this version does not know (left from an older package, as wave_lanes) is skipped, not fatal.
        if ($null -eq $v -or -not $opt.ContainsKey($k)) { Write-Warning "${ini}: skipped, not an option of this version: $line"; continue }
        $opt[$k] = $v
    }
}
if ($opt['frame_rate'] -notin '30', '40', '60') {
    throw "${ini}: frame_rate is 30, 40 or 60, not $($opt['frame_rate'])"
}
if ($opt['stream_budget'] -notmatch '^(default|[1-9][0-9]{0,6})$') {
    throw "${ini}: stream_budget is default or a number of MB (as 2000), not $($opt['stream_budget'])"
}
if ($opt['fsr_fg_version'] -notmatch '^(default|[0-9]+(\.[0-9]+){0,2})$') {
    throw "${ini}: fsr_fg_version is default or a version (as 3.1), not $($opt['fsr_fg_version'])"
}

# Only these switches: none taken over from the shell this is started in.
Get-ChildItem env:LARP_* | ForEach-Object { Remove-Item "env:$($_.Name)" }
$env:LARP_CACHE_DIR = Join-Path $here 'cache'
$env:LARP_DATA_DIR = Join-Path $here 'data'
$env:LARP_FRAME_RATE = $opt['frame_rate']
$env:LARP_DLSS_PATH = Join-Path $bin 'dlss'
$env:LARP_FSR_PATH = Join-Path $bin 'fsr'
$env:LARP_DS_TRIGGERS = '1'
$env:LARP_PROMPTS = 'auto'
$env:LARP_TRAINER = '1'
if ($opt['fsr_fg_version'] -ne 'default') { $env:LARP_FSR_FG_VERSION = $opt['fsr_fg_version'] }
# Optional: uncomment to enable MFGUnlocker (DLSS FG on RTX 30-series) or HDR10 output:
# $env:LARP_MFG_UNLOCKER = '1'
# $env:LARP_HDR = '1'

$logs = Join-Path $here 'logs'
New-Item -ItemType Directory -Force $env:LARP_CACHE_DIR, $env:LARP_DATA_DIR, $logs | Out-Null
$logPath = Join-Path $logs 'play.log'
Set-Location $here

# Your own settings: user.env and user.ps1 in the package's folder, beside options.ini. No zip carries them, so
# an update never replaces them (it replaces this file: nothing of yours belongs in here). They are read after
# the settings above and before the game starts, so what they set wins. A mistake in them is reported and the
# game starts all the same. user.example.ps1 and user.example.env show what goes in them.
# What the shortcuts (Jogar-*.cmd) set wins over user.env, which only gives the defaults.
$cmdOverrides = @{}
foreach ($k in 'USER_FSR_MODEL', 'USER_FSR_VERSION', 'USER_RT_MODE') {
    $val = [Environment]::GetEnvironmentVariable($k, 'Process')
    if ($val) { $cmdOverrides[$k] = $val }
}

$userEnv = Join-Path $here 'user.env'
if (Test-Path -LiteralPath $userEnv -PathType Leaf) {
    Write-Host "user.env: $userEnv"
    try {
        # NAME=value lines, taken as written (nothing in them is run); `#` or `;` starts a comment line.
        foreach ($userLine in Get-Content -LiteralPath $userEnv) {
            $userText = $userLine.Trim()
            if (-not $userText -or $userText -match '^[#;]') { continue }
            if ($userText -notmatch '^([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$') {
                Write-Warning "user.env: skipped, not NAME=value: $userLine"
                continue
            }
            $userName = $Matches[1]
            $userValue = $Matches[2]
            if ($userValue -match '^"(.*)"$' -or $userValue -match "^'(.*)'$") { $userValue = $Matches[1] }
            # An empty value takes the variable away.
            if ($userValue) { Set-Item -LiteralPath "env:$userName" -Value $userValue }
            elseif (Test-Path -LiteralPath "env:$userName") { Remove-Item -LiteralPath "env:$userName" }
        }
    } catch {
        Write-Warning "user.env: $($_.Exception.Message) The game starts all the same."
    }
}
foreach ($k in $cmdOverrides.Keys) {
    Set-Item -LiteralPath "env:$k" -Value $cmdOverrides[$k]
}
$userPs1 = Join-Path $here 'user.ps1'
if (Test-Path -LiteralPath $userPs1 -PathType Leaf) {
    Write-Host "user.ps1: $userPs1"
    try {
        . $userPs1
    } catch {
        Write-Warning "user.ps1, line $($_.InvocationInfo.ScriptLineNumber): $($_.Exception.Message) The game starts all the same."
    }
    $ErrorActionPreference = 'Stop'
    Set-Location -LiteralPath $here
}

# A measuring run (-CardTimes): after user.env and user.ps1, so nothing there takes it away. It is in the
# pipeline manifest's RUNTIME_ONLY list: the shader cache stays the one of the other shortcuts.
if ($CardTimes) { $env:LARP_CARD_TIMES = '1' }

# v5.1.2 compatibility: USER_FSR_MODEL is retired, larp.exe picks the folder itself (fsr4_model).
if ($env:USER_FSR_MODEL) {
    $fsrModel = $env:USER_FSR_MODEL.Trim().ToLowerInvariant()
    if ($fsrModel -in 'full', 'lite') {
        if (-not $env:LARP_FSR4_MODEL) { $env:LARP_FSR4_MODEL = $fsrModel }
        Write-Warning "USER_FSR_MODEL is retired: use fsr4_model = $fsrModel in data\7952987A\settings.ini (or F10). Mapped to LARP_FSR4_MODEL=$($env:LARP_FSR4_MODEL) for this run."
    } else {
        Write-Warning "USER_FSR_MODEL=$fsrModel is not full or lite: ignored"
    }
}

$args_ = @('run', "`"$title`"", '--execute')
if ($SeriesS) { $args_ += @('--console', 'series-s') }
if ($opt['stream_budget'] -ne 'default') { $args_ += @('--stream-budget', $opt['stream_budget']) }
$args_ += '--'
if (-not $Intro) { $args_ += '-skipToIIS' }
# LarpCity build line
$buildFile = Join-Path $here 'BUILD.txt'
if (Test-Path -LiteralPath $buildFile) { Write-Host ((Get-Content -LiteralPath $buildFile -TotalCount 1) + ' - releases: github.com/igarilho-cpu/larp-amd-rdna2-zen4/releases') }
Write-Host "game: $title, as an Xbox Series $(if ($SeriesS) { 'S' } else { 'X' })"
Write-Host "options.ini: $($opt['frame_rate']) frames a second, stream budget $($opt['stream_budget']), FSR frame generation version $($opt['fsr_fg_version'])"
if ([string]::IsNullOrWhiteSpace($Exe)) { $Exe = 'larp.exe' }
if ($Exe -match '[\\/]' -or $Exe -match '\.\.') { throw "invalid -Exe (must be a filename in bin\): $Exe" }
$exePath = Join-Path $bin $Exe
if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) { throw "missing executable: $exePath" }
if (-not [string]::IsNullOrWhiteSpace($Log)) {
    if ($Log -match '[\\/]' -or $Log -match '\.\.') { throw "invalid -Log (must be a filename in logs\): $Log" }
    $logPath = Join-Path $logs $Log
}
if ($CardTimes) { Write-Host 'card times: on (LARP_CARD_TIMES=1), a measuring run' }
Write-Host "exe:  $exePath"
Write-Host "log:  $logPath"
$p = Start-Process -FilePath $exePath -ArgumentList $args_ -NoNewWindow -PassThru `
    -RedirectStandardOutput $logPath -RedirectStandardError "$logPath.err"
$null = $p.Handle
$p.WaitForExit()
Get-Content "$logPath.err" | Add-Content $logPath
Remove-Item -LiteralPath "$logPath.err"
Write-Host "exit $($p.ExitCode)"
exit $p.ExitCode
