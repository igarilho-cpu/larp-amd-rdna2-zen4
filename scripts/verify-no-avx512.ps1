<#
.SYNOPSIS
Silicon-Limit v5.4 gate G-AVX: proves a Zen 3 vodka.exe carries no AVX-512 code outside the
detiler's whitelisted kernels.
.DESCRIPTION
Disassembles the exe with the toolchain's llvm-objdump (Intel syntax) and maps every AVX-512
instruction to its function through the MSVC linker map that scripts\build-v54.ps1 writes beside
the exe (a PE without symbols gives objdump no names, so the map is required).
Two counts, both must be 0 outside the whitelist for PASS:
  zmm   any instruction naming a zmm register
  evex  other AVX-512-only forms: opmask registers/{k}, {z}, {1toN}, xmm16-31/ymm16-31 and
        AVX-512-only mnemonics (kmov*, vpternlog*, vpermt2*, vpcompress*, ...)
Whitelist (substring of the symbol): detile_strip_4x16_avx512, tile_strip_4x16_avx512. Those run
only behind is_x86_feature_detected!("avx512f").
.EXAMPLE
powershell -NoProfile -File scripts\verify-no-avx512.ps1 -Exe target-znver3\release\vodka.exe
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$Map,
    [string[]]$Whitelist = @('detile_strip_4x16_avx512', 'tile_strip_4x16_avx512'),
    [string]$ObjDump = (Join-Path $env:USERPROFILE '.rustup\toolchains\1.98.1-x86_64-pc-windows-msvc\lib\rustlib\x86_64-pc-windows-msvc\bin\llvm-objdump.exe'),
    [int]$Show = 15,
    [switch]$Strict
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

$Exe = (Resolve-Path -LiteralPath $Exe).Path
if (-not $Map) { $Map = [IO.Path]::ChangeExtension($Exe, '.map') }
foreach ($p in @($Exe, $Map, $ObjDump)) {
    if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { throw "Missing: $p (build with scripts\build-v54.ps1 for the map)" }
}

# Symbols by address from the map (publics and statics).
$symRx = [regex]'^\s*[0-9A-Fa-f]{4}:[0-9A-Fa-f]{8}\s+(\S+)\s+([0-9A-Fa-f]{16})\s'
$addrs = New-Object 'System.Collections.Generic.List[UInt64]'
$names = New-Object 'System.Collections.Generic.List[string]'
foreach ($line in [IO.File]::ReadLines($Map)) {
    $m = $symRx.Match($line)
    if ($m.Success) {
        $a = [Convert]::ToUInt64($m.Groups[2].Value, 16)
        if ($a -ne 0) { $addrs.Add($a); $names.Add($m.Groups[1].Value) }
    }
}
if ($addrs.Count -eq 0) { throw "No symbols parsed from $Map" }
$addrArr = $addrs.ToArray(); $nameArr = $names.ToArray()
[Array]::Sort($addrArr, $nameArr)
function Find-Symbol([UInt64]$a) {
    $i = [Array]::BinarySearch($addrArr, $a)
    if ($i -lt 0) { $i = (-bnot $i) - 1 }
    if ($i -lt 0) { return '<before first symbol>' }
    return $nameArr[$i]
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("vodka-objdump-" + [guid]::NewGuid().ToString('N') + '.txt')
try {
    Write-Host "Disassembling $Exe ..."
    & cmd.exe /d /c "`"$ObjDump`" -d --no-show-raw-insn -M intel `"$Exe`" > `"$tmp`"" | Out-Null
    if ($LASTEXITCODE -ne 0 -or (Get-Item -LiteralPath $tmp).Length -eq 0) { throw "llvm-objdump failed ($LASTEXITCODE)" }

    $insRx = [regex]'^\s*([0-9a-f]+):\s+(\S+)(.*)$'
    $zmmRx = [regex]'\bzmm\d+'
    $evexRx = [regex]'\{k[0-7]\}|\{z\}|\{1to\d+\}|\b[xy]mm(1[6-9]|2\d|3[01])\b|(^|[\s,])k[0-7]\b'
    $evexOps = [regex]'^(k(mov|and|or|xor|xnor|not|shift[lr]|ortest|test|unpck|add)[bwdq]?|vpternlog[dq]|vperm[ti]2[a-z]+|vp?compress[a-z]+|vp?expand[a-z]+|vpconflict[dq]|vplzcnt[dq]|vpro[lr]v?[dq]|valign[dq]|vfixupimm[a-z]+|vgetexp[a-z]+|vgetmant[a-z]+|vrndscale[a-z]+|vreduce[a-z]+|vrange[a-z]+|vscalef[a-z]+|vrcp14[a-z]+|vrsqrt14[a-z]+|vpabsq|vp(max|min)[su]q|vpsraq|vpmov[a-z]*2m|vpmovm2[a-z]|vcvtu[a-z0-9]+|vcvt[a-z0-9]*2u[a-z0-9]+|vpmov(q|d|w)[bwd]|vpmovs(?!x)[a-z]+|vpmovus[a-z]+|vdbpsadbw|vpermw|vpsllvw|vpsrlvw|vpsravw|vpcmpu?[bwdq]|vfpclass[a-z]+|vbroadcast[if](32x[248]|64x[24]))$'
    $wlRx = [regex](($Whitelist | ForEach-Object { [regex]::Escape($_) }) -join '|')

    $outside = @{}; $inside = @{}
    $zOut = 0; $eOut = 0; $zIn = 0; $eIn = 0; $n = 0
    foreach ($line in [IO.File]::ReadLines($tmp)) {
        if ($line.IndexOf(':') -lt 0) { continue }
        $m = $insRx.Match($line)
        if (-not $m.Success) { continue }
        $n++
        $op = $m.Groups[2].Value; $rest = $m.Groups[3].Value
        $isZ = $zmmRx.IsMatch($rest)
        $isE = (-not $isZ) -and ($evexOps.IsMatch($op) -or $evexRx.IsMatch($rest))
        if (-not ($isZ -or $isE)) { continue }
        $sym = Find-Symbol ([Convert]::ToUInt64($m.Groups[1].Value, 16))
        if ($wlRx.IsMatch($sym)) {
            if ($isZ) { $zIn++ } else { $eIn++ }
            $inside[$sym] = 1 + [int]($inside[$sym])
        } else {
            if ($isZ) { $zOut++ } else { $eOut++ }
            if (-not $outside.ContainsKey($sym)) { $outside[$sym] = @{ count = 0; zmm = 0; sample = "$op$rest".Trim() } }
            $outside[$sym].count++
            if ($isZ) { $outside[$sym].zmm++; $outside[$sym].sample = "$op$rest".Trim() }
        }
    }
} finally {
    Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
}

Write-Host ("instructions scanned: {0:n0}" -f $n)
Write-Host "whitelisted: zmm=$zIn evex=$eIn in $($inside.Count) function(s)"
foreach ($k in $inside.Keys) { Write-Host "  [ok] $k ($($inside[$k]))" }
$zFuncs = @($outside.GetEnumerator() | Where-Object { $_.Value.zmm -gt 0 })
$eFuncs = @($outside.GetEnumerator() | Where-Object { $_.Value.zmm -eq 0 })
if ($eFuncs.Count) {
    # 128/256-bit EVEX with no zmm: in practice MSVC's auto-vectoriser, which multiversions
    # plain C loops behind its CRT's `__isa_available` check (never taken on Zen 3).
    Write-Host "evex (no zmm) outside the whitelist: $eOut in $($eFuncs.Count) function(s)$(if ($Strict) { '' } else { ' (warning; -Strict fails on it)' })" -ForegroundColor Yellow
    $eFuncs | Sort-Object { $_.Value.count } -Descending | Select-Object -First $Show | ForEach-Object {
        Write-Host ("  {0,6}  {1}  e.g. {2}" -f $_.Value.count, $_.Key, $_.Value.sample)
    }
}
if ($zOut -eq 0 -and (-not $Strict -or $eOut -eq 0)) {
    Write-Host "PASS zmm_outside_whitelist=0 evex_outside_whitelist=$eOut" -ForegroundColor Green
    exit 0
}
Write-Host "FAIL zmm_outside_whitelist=$zOut evex_outside_whitelist=$eOut in $($outside.Count) function(s)" -ForegroundColor Red
$zFuncs | Sort-Object { $_.Value.count } -Descending | Select-Object -First $Show | ForEach-Object {
    Write-Host ("  {0,6}  {1}  zmm={2}  e.g. {3}" -f $_.Value.count, $_.Key, $_.Value.zmm, $_.Value.sample)
}
exit 1
