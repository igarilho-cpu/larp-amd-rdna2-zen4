# Silicon-Limit v5.4 - launch extras (Ryzen 5 7600X + RX 6650 XT 8 GB, ReBAR ON)

# FSR version chosen by a shortcut (empty: the newest the driver offers, FSR 4 / 4.1.2).
if ($env:USER_FSR_VERSION) {
    $env:LARP_FSR_VERSION = $env:USER_FSR_VERSION
    Write-Host "FSR version override: $($env:LARP_FSR_VERSION)"
}

# Ray tracing chosen by the shortcut: hardware (Com RT) or off (Sem RT).
if ($env:USER_RT_MODE) {
    $env:LARP_RT = $env:USER_RT_MODE
    Write-Host "Ray Tracing: $($env:LARP_RT)"
}

# larp.exe at High priority, set in the background without holding the launch.
$targetExe = Join-Path $bin 'larp.exe'
$prioScript = @"
`$target = '$targetExe'
for (`$i = 0; `$i -lt 60; `$i++) {
    Start-Sleep -Milliseconds 500
    `$procs = Get-Process -Name 'larp' -ErrorAction SilentlyContinue | Where-Object { `$_.Path -eq `$target }
    if (`$procs) {
        foreach (`$pr in `$procs) {
            try { `$pr.PriorityClass = 'High' } catch {}
        }
        break
    }
}
"@
Start-Process -FilePath 'powershell.exe' -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-Command', $prioScript)
