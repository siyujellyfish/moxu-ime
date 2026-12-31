param([Parameter(Mandatory)][string]$Root)
$ErrorActionPreference = 'Stop'
# Diagnostic character n-gram F2 (orders 1-6, NFC, whitespace excluded).
# Short authored development corpus, not an independent semantic acceptance set.
$rows = @(Get-Content -LiteralPath (Join-Path $PSScriptRoot 'corpus.tsv') -Encoding UTF8)
if ($rows.Count -ne 20) { throw 'Unexpected corpus size' }
function Get-Grams([string]$Text,[int]$N) {
    $text = [regex]::Replace($Text.Normalize([Text.NormalizationForm]::FormC),'\s','')
    # Current corpus is BMP; reject supplementary characters instead of silently splitting surrogate pairs.
    # Translation output may include supplementary characters, so explicitly report unsupported score.
    if ([regex]::IsMatch($text,'[\uD800-\uDFFF]')) { throw 'Diagnostic scorer expects BMP text' }
    $counts = [Collections.Generic.Dictionary[string,int]]::new([StringComparer]::Ordinal)
    for ($i=0; $i+$N -le $text.Length; $i++) {
        $g=$text.Substring($i,$N)
        if ($counts.ContainsKey($g)) { $counts[$g]++ } else { $counts.Add($g,1) }
    }
    return ,$counts
}
foreach ($engine in @('OPUS','BERGAMOT')) {
    foreach ($direction in @('zh-en','en-zh')) {
        $workerDir = if ($engine -eq 'OPUS') { $direction } elseif ($direction -eq 'zh-en') { 'zh-Hant-en' } else { 'en-zh-Hant' }
        $path = Join-Path $Root "$engine-$workerDir.stdout"
        if (!(Test-Path -LiteralPath $path)) { Write-Warning "QUALITY_PENDING $engine $direction missing output"; continue }
        $lines = @(Get-Content -LiteralPath $path -Encoding UTF8)
        $outputs = @{}
        foreach ($line in $lines) {
            if ($line -cmatch '^OUTPUT\t([0-9]+)\t([0-9]+)\t(.+)$') {
                $id=[int]$Matches[1]
                if ($id -ge $rows.Count -or $outputs.ContainsKey($id)) { throw 'Invalid output identity' }
                $outputs[$id]=$Matches[3]
            }
        }
        if ($outputs.Count -ne $rows.Count -or @($lines | Where-Object { $_ -match '^WARM_COUNT 100 P50_US \d+ P95_US \d+ P99_US \d+$' }).Count -ne 1) {
            Write-Warning "QUALITY_PENDING $engine $direction incomplete run ($($outputs.Count)/20)"
            continue
        }
        $sumP=0.0; $sumR=0.0; $orders=0
        for ($n=1; $n -le 6; $n++) {
            $hit=0L; $hyp=0L; $ref=0L
            for ($i=0; $i -lt $rows.Count; $i++) {
                $pair=$rows[$i].Split([char]9)
                if ($pair.Count -ne 2) { throw 'Invalid reference pair' }
                $target=if ($direction -eq 'zh-en') { $pair[1] } else { $pair[0] }
                $a=Get-Grams $outputs[$i] $n
                $b=Get-Grams $target $n
                foreach ($g in $a.Keys) { $hyp += $a[$g]; if ($b.ContainsKey($g)) { $hit += [Math]::Min($a[$g],$b[$g]) } }
                foreach ($v in $b.Values) { $ref += $v }
            }
            if ($hyp -gt 0 -and $ref -gt 0) { $sumP += $hit/[double]$hyp; $sumR += $hit/[double]$ref; $orders++ }
        }
        if ($orders -eq 0) { throw 'No effective n-gram orders' }
        $p=$sumP/$orders; $r=$sumR/$orders
        $score=if ($p+$r -gt 0) { 100*5*$p*$r/(4*$p+$r) } else { 0.0 }
        "QUALITY_DIAGNOSTIC $engine $direction pairs=$($outputs.Count) chrF2=$($score.ToString('F4',[Globalization.CultureInfo]::InvariantCulture))"
    }
}
