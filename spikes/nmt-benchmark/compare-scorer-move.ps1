# Explicit same-host scorer-copy experiment, run after original W16 benchmark.
# Reuse the same source/build tree and verified model assets, no extra downloads.
param(
    [Parameter(Mandatory)][string]$Root,
    [Parameter(Mandatory)][string]$Marian,
    [Parameter(Mandatory)][string]$Build,
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Models,
    [Parameter(Mandatory)][string]$Fixture,
    [Parameter(Mandatory)][string]$Holdout
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'measure.ps1')
function Run-Checked([string]$Program,[string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed: $LASTEXITCODE" }
}
function Read-Outputs([string]$Path,[int]$Count) {
    $lines = @(Get-Content -LiteralPath $Path -Encoding UTF8)
    $outputs = @($lines | Where-Object { $_ -cmatch '^OUTPUT\t' })
    if ($outputs.Count -ne $Count) { throw "Incomplete output: $Path" }
    if (@($lines | Where-Object { $_ -cmatch '^WARM_COUNT 100 P50_US \d+ P95_US \d+ P99_US \d+$' }).Count -ne 1) {
        throw "Missing warm timing: $Path"
    }
    if (@($lines | Where-Object { $_ -cmatch '^MEMORY_PHASE after_first ws_bytes=\d+ peak_ws_bytes=\d+ private_bytes=\d+$' }).Count -ne 1) {
        throw "Missing memory counters: $Path"
    }
    for ($i=0; $i -lt $Count; $i++) {
        $fields = $outputs[$i].Split([char]9)
        if ($fields.Count -ne 4 -or $fields[1] -cne [string]$i -or $fields[2] -cnotmatch '^\d+$') {
            throw "Invalid output identity: $Path"
        }
        $fields[3]
    }
}
$runtime = Split-Path $Exe
$baselineDir = Join-Path $Root 'w16-stock'
New-Item -ItemType Directory -Path $baselineDir | Out-Null
foreach ($name in @('native-sample.exe','bergamot.dll')) {
    $source = Join-Path $runtime $name
    $dest = Join-Path $baselineDir $name
    Copy-Item -LiteralPath $source -Destination $dest
    $hash = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash.ToLowerInvariant()
    if ((Get-FileHash -LiteralPath $dest -Algorithm SHA256).Hash.ToLowerInvariant() -cne $hash) {
        throw 'Baseline runtime copy mismatch'
    }
    "SCORER_RUNTIME stock $name $((Get-Item -LiteralPath $dest).Length) $hash"
}
& (Join-Path $PSScriptRoot '../../tools/nmt-research/apply-scorer-move.ps1') -MarianRoot $Marian
Run-Checked cmake @('--build',$Build,'--config','Release','-j3','--target','native-sample')
foreach ($name in @('native-sample.exe','bergamot.dll')) {
    $path = Join-Path $runtime $name
    "SCORER_RUNTIME move $name $((Get-Item -LiteralPath $path).Length) $((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant())"
}
if ((Get-FileHash -LiteralPath (Join-Path $runtime 'bergamot.dll')).Hash -ceq (Get-FileHash -LiteralPath (Join-Path $baselineDir 'bergamot.dll')).Hash) {
    throw 'Patched DLL identical; verify rebuild'
}
$engines = @{ stock=(Join-Path $baselineDir 'native-sample.exe'); move=$Exe }
$failures = @()
foreach ($round in @(1,2)) {
    $order = if ($round -eq 1) { @('stock','move') } else { @('move','stock') }
    foreach ($direction in @('zh-Hant-en','en-zh-Hant')) {
        $config = Join-Path (Join-Path $Models $direction) 'workspace-16.yml'
        foreach ($set in @('dev','H1')) {
            $inputFile = if ($set -eq 'dev') { $Fixture } else { $Holdout }
            $count = if ($set -eq 'dev') { 20 } else { 50 }
            $outputs = @{}
            foreach ($variant in $order) {
                $label = "SCORER-R$round-$variant-$set"
                try {
                    Measure-Worker $label $direction $engines[$variant] @(('"' + $config + '"'),('"' + $inputFile + '"'),$direction) $Root
                    $outputs[$variant] = @(Read-Outputs (Join-Path $Root "$label-$direction.stdout") $count)
                } catch {
                    $failures += "$label $direction : $_"
                    Write-Warning "$label $direction : $_"
                }
            }
            if (!$outputs.ContainsKey('stock') -or !$outputs.ContainsKey('move')) {
                $failures += "Incomplete comparison R$round $direction $set"
                continue
            }
            $matched = 0
            for ($i=0; $i -lt $count; $i++) {
                if ([string]::Equals($outputs.stock[$i],$outputs.move[$i],[StringComparison]::Ordinal)) {
                    $matched++
                } else {
                    "SCORER_DIFF round=$round direction=$direction set=$set id=$i"
                }
            }
            "SCORER_PARITY round=$round direction=$direction set=$set matches=$matched/$count"
            if ($matched -ne $count) { $failures += "Scorer output difference R$round $direction $set" }
        }
    }
}
# Exercise the actual verified launch path on the patched binary, against its
# own same-host first-pass dev output. CI-produced runtime pins are research
# identity only, not independently approved release identities.
foreach ($direction in @('zh-Hant-en','en-zh-Hant')) {
    try {
        $dll = Join-Path $runtime 'bergamot.dll'
        $env:MOXU_NATIVE_EXE = $Exe
        $env:MOXU_NATIVE_MODELS = $Models
        $env:MOXU_NATIVE_EXE_BYTES = [string](Get-Item -LiteralPath $Exe).Length
        $env:MOXU_NATIVE_DLL_BYTES = [string](Get-Item -LiteralPath $dll).Length
        $env:MOXU_NATIVE_EXE_SHA256 = (Get-FileHash -LiteralPath $Exe).Hash.ToLowerInvariant()
        $env:MOXU_NATIVE_DLL_SHA256 = (Get-FileHash -LiteralPath $dll).Hash.ToLowerInvariant()
        $env:MOXU_NATIVE_DIRECTION = $direction
        $env:MOXU_NATIVE_REFERENCE = Join-Path $Root "SCORER-R1-move-dev-$direction.stdout"
        Run-Checked cargo @('test','--manifest-path','spikes/ipc/Cargo.toml','--locked','--test','nmt_native','--','--ignored','--nocapture')
        "SCORER_NATIVE_PASS $direction"
    } catch {
        $failures += "Patched native $direction : $_"
        Write-Warning "Patched native $direction : $_"
    } finally {
        foreach ($key in @('MOXU_NATIVE_EXE','MOXU_NATIVE_MODELS','MOXU_NATIVE_EXE_BYTES','MOXU_NATIVE_DLL_BYTES','MOXU_NATIVE_EXE_SHA256','MOXU_NATIVE_DLL_SHA256','MOXU_NATIVE_DIRECTION','MOXU_NATIVE_REFERENCE')) {
            Remove-Item "Env:$key" -ErrorAction SilentlyContinue
        }
    }
}
try {
    & (Join-Path $PSScriptRoot '../../tools/nmt-research/audit-native.ps1') -BuildRoot $Build -RuntimeDirectory $runtime
} catch {
    $failures += "Patched native inventory : $_"
    Write-Warning "Patched native inventory : $_"
}
if ($failures.Count -gt 0) { throw ($failures -join '; ') }
"SCORER_COMPARISON_COMPLETE workers=16 paired_output_rows=280 rounds=2"
