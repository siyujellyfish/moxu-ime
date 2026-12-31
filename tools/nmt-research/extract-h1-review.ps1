# Parse one downloaded CI job log into a complete H1 review queue.
# No network, no inference, no automatic semantic score or exclusion of missing rows.
param(
    [Parameter(Mandatory)][string]$LogPath,
    [Parameter(Mandatory)][string]$OutputPath
)
$ErrorActionPreference = 'Stop'
$corpusPath = Join-Path $PSScriptRoot '../../docs/phase3/nmt-holdout-h1.tsv'
$corpusHash = (Get-FileHash -LiteralPath $corpusPath -Algorithm SHA256).Hash.ToLowerInvariant()
$corpus = @(Import-Csv -LiteralPath $corpusPath -Delimiter ([char]9) -Encoding UTF8)
if ($corpus.Count -ne 50) { throw 'Expected frozen H1 50 rows' }
for ($i=0; $i -lt 50; $i++) {
    if ($corpus[$i].id -cne ('H{0:D3}' -f ($i+1))) { throw 'Invalid H1 ID order' }
}
$lines = @(Get-Content -LiteralPath $LogPath -Encoding UTF8 | ForEach-Object {
    $_ -replace '^\d{4}-\d{2}-\d{2}T\S+\s',''
})
$hashLines = @($lines | Where-Object { $_ -cmatch '^HOLDOUT_SHA256 [0-9a-f]{64}$' })
if ($hashLines.Count -ne 1 -or $hashLines[0] -cne "HOLDOUT_SHA256 $corpusHash") { throw 'H1 corpus hash missing or mismatched' }
$expected = @{}
foreach ($workspace in @(16,32)) {
    foreach ($direction in @('zh-Hant-en','en-zh-Hant')) {
        $expected["BERGAMOT-W$workspace-H1|$direction"] = $null
    }
}
$pending = [Collections.Generic.List[string]]::new()
$records = [Collections.Generic.List[object]]::new()
foreach ($line in $lines) {
    if ($line -cmatch '^OUTPUT\t' -or $line -cmatch '^WARM_COUNT ' -or $line -cmatch '^SETUP_US ') {
        $pending.Add($line)
        continue
    }
    if ($line -cmatch '^WORKER_RESULT (\S+) (\S+) exit=(-?\d+)\b') {
        $engine=$Matches[1]; $dir=$Matches[2]; $exit=[int64]$Matches[3]
        $key="$engine|$dir"
        if ($expected.ContainsKey($key)) {
            if ($null -ne $expected[$key]) { throw "Duplicate worker result: $key" }
            $outputs = @{}
            foreach ($result in $pending) {
                if ($result -cmatch '^OUTPUT\t(\d+)\t(\d+)\t(.+)$') {
                    $id=[int]$Matches[1]
                    if ($id -ge 50 -or $outputs.ContainsKey($id)) { throw "Invalid output identity: $key" }
                    $outputs[$id]=@{text=$Matches[3];elapsed_us=[int64]$Matches[2]}
                }
            }
            $warm = @($pending | Where-Object { $_ -cmatch '^WARM_COUNT 100 P50_US \d+ P95_US \d+ P99_US \d+$' })
            $expected[$key]=@{exit=$exit;outputs=$outputs;complete=($exit -eq 0 -and $outputs.Count -eq 50 -and $warm.Count -eq 1)}
        }
        $pending.Clear()
    }
}
foreach ($key in ($expected.Keys | Sort-Object)) {
    $parts=$key.Split('|')
    $engine=$parts[0]; $direction=$parts[1]
    $result=$expected[$key]
    for ($i=0; $i -lt 50; $i++) {
        $row=$corpus[$i]
        $item=if ($null -ne $result -and $result.outputs.ContainsKey($i)) {$result.outputs[$i]} else {$null}
        $source=if ($direction -eq 'zh-Hant-en') {$row.'zh-Hant'} else {$row.en}
        $reference=if ($direction -eq 'zh-Hant-en') {$row.en} else {$row.'zh-Hant'}
        $records.Add([pscustomobject]@{
            engine=$engine;direction=$direction;id=$row.id;category=$row.category
            source=$source;reference=$reference;meaning_to_preserve=$row.meaning_to_preserve
            output=if ($null -ne $item) {$item.text} else {$null}
            elapsed_us=if ($null -ne $item) {$item.elapsed_us} else {$null}
            worker_exit=if ($null -ne $result) {$result.exit} else {$null}
            run_complete=($null -ne $result -and $result.complete)
            score=if ($null -eq $item) {0} else {$null}
            critical=$null
            reason=if ($null -eq $item) {'Missing or failed output; review required'} else {$null}
        })
    }
}
if ($records.Count -ne 200) { throw 'Review queue cardinality mismatch' }
$report=[ordered]@{
    corpus_sha256=$corpusHash
    source_log_sha256=(Get-FileHash -LiteralPath $LogPath -Algorithm SHA256).Hash.ToLowerInvariant()
    method='H1 extraction only; nonmissing semantic ratings intentionally null'
    expected_rows=200
    received_rows=@($records | Where-Object {$null -ne $_.output}).Count
    rows=$records
}
if (Test-Path -LiteralPath $OutputPath) { throw 'Refuse to overwrite existing review evidence' }
$report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $OutputPath -Encoding utf8NoBOM
"H1_REVIEW_QUEUE expected=$($report.expected_rows) received=$($report.received_rows)"
if (@($expected.Values | Where-Object { $null -eq $_ -or !$_.complete }).Count -ne 0) {
    throw 'H1 worker results incomplete; queue retained with explicit missing rows'
}
