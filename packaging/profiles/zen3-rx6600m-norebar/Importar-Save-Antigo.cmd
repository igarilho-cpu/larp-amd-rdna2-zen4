@echo off
rem Traz o save de uma instalacao antiga para esta. Copia SOMENTE as duas pastas de save:
rem   data\7952987A\saves    (o progresso do jogo: SARC0000, SARC0015, Player...)
rem   data\7952987A\storage  (o armazenamento local do jogo)
rem NAO copia settings.ini, user.env nem cache: foi isso que estragou a configuracao na v5.5.
rem Uso: de dois cliques e cole a pasta antiga, ou arraste a pasta antiga para cima deste arquivo.
setlocal
set "IMP_SELF=%~f0"
set "IMP_HERE=%~dp0"
set "IMP_FROM=%~1"
powershell -NoProfile -ExecutionPolicy Bypass -Command "$t=[IO.File]::ReadAllText($env:IMP_SELF); $i=$t.LastIndexOf('#IMPORTAR-PS#'); & ([scriptblock]::Create($t.Substring($i)))"
set "IMP_RC=%errorlevel%"
if not defined IMP_NOPAUSE pause
exit /b %IMP_RC%

#IMPORTAR-PS#
$ErrorActionPreference = 'Stop'
$id = 'data\7952987A'
$names = 'saves', 'storage'
$jobs = @()
$moved = @()
try {
    $here = $env:IMP_HERE.TrimEnd('\')
    $to = Join-Path $here $id
    $from = $env:IMP_FROM
    if (-not $from) {
        Write-Host ''
        Write-Host 'Pasta da instalacao ANTIGA (a que tem a pasta data dentro).'
        Write-Host 'Exemplo: C:\Jogos\Larp-v5.5-apex-zen3-rx6600m-norebar'
        $from = Read-Host 'Cole o caminho e aperte Enter'
    }
    $from = "$from".Trim().Trim('"').TrimEnd('\')
    if (-not $from) { throw 'nenhuma pasta informada' }
    if (-not (Test-Path -LiteralPath $from -PathType Container)) { throw "pasta nao encontrada: $from" }
    $from = (Get-Item -LiteralPath $from).FullName.TrimEnd('\')

    # Servem a pasta do emulador, a pasta data ou a propria 7952987A.
    $old = $null
    foreach ($c in @((Join-Path $from $id), (Join-Path $from '7952987A'), $from)) {
        if (@($names | Where-Object { Test-Path -LiteralPath (Join-Path $c $_) -PathType Container }).Count) { $old = $c; break }
    }
    if (-not $old) { throw "nao achei $id\saves nem $id\storage dentro de $from" }
    $old = (Get-Item -LiteralPath $old).FullName.TrimEnd('\')
    if ($old -ieq $to) { throw 'a pasta antiga e esta mesma instalacao' }
    if (Get-Process -Name 'larp*', 'vodka*' -ErrorAction SilentlyContinue) { throw 'feche o jogo antes de importar o save' }

    # 1. Copia para pastas de trabalho ao lado e confere cada arquivo. O save atual ainda nao foi tocado.
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    New-Item -ItemType Directory -Force -Path $to | Out-Null
    Write-Host ''
    Write-Host "Instalacao antiga: $old"
    foreach ($n in $names) {
        $src = Join-Path $old $n
        $files = @()
        if (Test-Path -LiteralPath $src -PathType Container) { $files = @(Get-ChildItem -LiteralPath $src -Recurse -File -Force) }
        if ($files.Count -eq 0) { Write-Host "  ${n}: nada para copiar (a pasta desta instalacao fica como esta)"; continue }
        $work = Join-Path $to "$n-importando-$stamp"
        $jobs += [pscustomobject]@{ Name = $n; Work = $work; Dest = (Join-Path $to $n); Kept = (Join-Path $to "$n-antes-$stamp") }
        Copy-Item -LiteralPath $src -Destination $work -Recurse -Force
        foreach ($f in $files) {
            $copy = Join-Path $work $f.FullName.Substring($src.Length + 1)
            if (-not (Test-Path -LiteralPath $copy -PathType Leaf)) { throw "faltou copiar: $($f.FullName)" }
            if ((Get-FileHash -LiteralPath $copy).Hash -ne (Get-FileHash -LiteralPath $f.FullName).Hash) { throw "copia diferente: $($f.FullName)" }
        }
        Write-Host ("  {0}: {1} arquivos, {2:n1} MB, ultimo em {3:dd/MM/yyyy HH:mm}" -f $n, $files.Count, (($files | Measure-Object -Property Length -Sum).Sum / 1MB), ($files | Sort-Object LastWriteTime | Select-Object -Last 1).LastWriteTime)
    }
    if ($jobs.Count -eq 0) { throw "as pastas de save antigas estao vazias: $old" }
    if (@($jobs | Where-Object { $_.Name -eq 'saves' }).Count -eq 0) { Write-Host '  AVISO: a instalacao antiga nao tem progresso salvo em saves.' -ForegroundColor Yellow }

    # 2. Guarda o save que estava aqui (nunca apagado) e poe o antigo no lugar; se falhar, desfaz.
    foreach ($j in $jobs) {
        $had = Test-Path -LiteralPath $j.Dest
        if ($had) { Move-Item -LiteralPath $j.Dest -Destination $j.Kept }
        $moved += [pscustomobject]@{ Job = $j; Had = $had }
        Move-Item -LiteralPath $j.Work -Destination $j.Dest
    }
    Write-Host ''
    Write-Host 'PRONTO: save importado. As configuracoes novas continuam as do pacote.' -ForegroundColor Green
    foreach ($m in $moved) { if ($m.Had) { Write-Host "  O save que estava aqui ficou guardado em: $($m.Job.Kept)" } }
    exit 0
} catch {
    $why = $_.Exception.Message
    foreach ($m in $moved) {
        if ((Test-Path -LiteralPath $m.Job.Dest) -and -not (Test-Path -LiteralPath $m.Job.Work)) { Move-Item -LiteralPath $m.Job.Dest -Destination $m.Job.Work -ErrorAction SilentlyContinue }
        if ($m.Had -and -not (Test-Path -LiteralPath $m.Job.Dest)) { Move-Item -LiteralPath $m.Job.Kept -Destination $m.Job.Dest -ErrorAction SilentlyContinue }
    }
    foreach ($j in $jobs) { if (Test-Path -LiteralPath $j.Work) { Remove-Item -LiteralPath $j.Work -Recurse -Force -ErrorAction SilentlyContinue } }
    Write-Host ''
    Write-Host "NAO IMPORTADO: $why" -ForegroundColor Red
    Write-Host 'O save desta instalacao continua como estava.'
    exit 1
}
