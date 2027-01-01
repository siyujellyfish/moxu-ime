# Explicit pinned source normalization; no distribution approval.
# Uses Windows PowerShell/.NET only; never opens Excel or executes workbook content.
param([string]$ExportRoot)
$ErrorActionPreference = 'Stop'
if ($ExportRoot -and ($env:CI -ne 'true' -or $env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64' -or $env:CONTEXT_SOURCE -ne 'true' -or !(Test-Path -LiteralPath $ExportRoot -PathType Container))) { throw 'Resident export requires explicit disposable pinned context staging' }
$limit = 64MB
$xmlLimit = 128MB
$root = Join-Path $env:RUNNER_TEMP ('moxu-naer-' + [guid]::NewGuid().ToString('N'))
$urls = [ordered]@{
    tbcl = 'https://coct.naer.edu.tw/file/files/TBCL%E8%8F%AF%E8%AA%9E%E6%96%87%E8%A9%9E%E8%A1%A82026%E4%BF%AE%E8%A8%82%E7%89%88%28%E5%90%AB%E4%B8%BB%E8%A9%9E%E8%A1%A8%E8%88%87%E9%99%84%E9%8C%84%29_1130.xlsx?download=1%3Fdownload%3Dtrue'
    frequency = 'https://coct.naer.edu.tw/file/files/%E9%80%9A%E7%94%A8%E8%A9%9E%E9%A0%BB%E8%A1%A8%20-%20%E5%AE%9A%E7%A8%BF1141208.xlsx?download=true'
}
function Get-PublicWorkbook([string] $Url, [string] $Path) {
    $handler = [Net.Http.HttpClientHandler]::new()
    $handler.AllowAutoRedirect = $false
    $client = [Net.Http.HttpClient]::new($handler)
    $deadline = [Threading.CancellationTokenSource]::new([TimeSpan]::FromSeconds(120))
    $response = $null
    $inputStream = $null
    $outputStream = $null
    try {
        $response = $client.GetAsync($Url, [Net.Http.HttpCompletionOption]::ResponseHeadersRead, $deadline.Token).GetAwaiter().GetResult()
        [void] $response.EnsureSuccessStatusCode()
        if ($null -ne $response.Content.Headers.ContentLength -and $response.Content.Headers.ContentLength -gt $limit) {
            throw 'Workbook download exceeds size bound'
        }
        $inputStream = $response.Content.ReadAsStream($deadline.Token)
        $outputStream = [IO.File]::Open($Path, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        $buffer = [byte[]]::new(65536)
        $total = 0L
        while (($count = $inputStream.ReadAsync($buffer, 0, $buffer.Length, $deadline.Token).GetAwaiter().GetResult()) -gt 0) {
            $total += $count
            if ($total -gt $limit) { throw 'Workbook download exceeds size bound' }
            $outputStream.Write($buffer, 0, $count)
        }
        if ($total -eq 0) { throw 'Empty download' }
    } finally {
        if ($null -ne $outputStream) { $outputStream.Dispose() }
        if ($null -ne $inputStream) { $inputStream.Dispose() }
        if ($null -ne $response) { $response.Dispose() }
        $deadline.Dispose()
        $client.Dispose()
    }
}
function Open-Part([IO.Compression.ZipArchive] $Archive, [string] $Name) {
    $entry = $Archive.GetEntry($Name)
    if ($null -eq $entry -or $entry.Length -gt $xmlLimit) { throw "Missing or oversized XML part: $Name" }
    $settings = [Xml.XmlReaderSettings]::new()
    $settings.DtdProcessing = [Xml.DtdProcessing]::Prohibit
    $settings.XmlResolver = $null
    $settings.MaxCharactersInDocument = $xmlLimit
    $settings.CloseInput = $true
    return [Xml.XmlReader]::Create($entry.Open(), $settings)
}
function Read-Part([IO.Compression.ZipArchive] $Archive, [string] $Name) {
    $reader = Open-Part $Archive $Name
    try {
        $document = [Xml.XmlDocument]::new()
        $document.XmlResolver = $null
        $document.Load($reader)
        return ,$document
    } finally { $reader.Dispose() }
}
# The pinned workbook headers may contain layout line breaks/control marks.
# Normalize only header presentation (same as the prior inspection output);
# never normalize a word, pronunciation or frequency cell this way.
function Canonical-Header([string] $Value) {
    return ([regex]::Replace($Value, '[\s\p{Cc}\p{Cf}]+', ' ')).Trim()
}
function Require-Header([string] $Actual, [string] $Expected, [string] $Field) {
    if ((Canonical-Header $Actual) -cne $Expected) {
        $units = ($Actual.ToCharArray() | ForEach-Object { '{0:X4}' -f [int]$_ }) -join ' '
        throw "Unexpected pinned header $Field (UTF16=$units)"
    }
}
# Only the pinned main worksheet is used; appendices are not imported.
function Read-MainRows([string] $Path, [int] $ExpectedRows, [string[]] $Columns, [scriptblock] $Consume) {
    $archive = [IO.Compression.ZipFile]::OpenRead($Path)
    try {
        $shared = Read-Part $archive 'xl/sharedStrings.xml'
        $strings = [Collections.Generic.List[string]]::new()
        foreach ($item in $shared.DocumentElement.ChildNodes) {
            if ($item.LocalName -ne 'si') { continue }
            if ($strings.Count -ge 1000000) { throw 'Shared string limit' }
            $strings.Add(($item.SelectNodes('.//*[local-name()="t"]') | ForEach-Object { $_.InnerText }) -join '')
        }
        $reader = Open-Part $archive 'xl/worksheets/sheet1.xml'
        try {
            $seen = 0
            while ($reader.Read()) {
                if ($reader.NodeType -ne [Xml.XmlNodeType]::Element -or $reader.LocalName -ne 'row') { continue }
                $seen++
                if ($seen -gt $ExpectedRows -or $reader.GetAttribute('r') -cne "$seen") { throw 'Unexpected row sequence' }
                $sub = $reader.ReadSubtree()
                try {
                    $doc = [Xml.XmlDocument]::new()
                    $doc.XmlResolver = $null
                    $doc.Load($sub)
                    $values = @{}
                    foreach ($cell in $doc.DocumentElement.ChildNodes) {
                        if ($cell.LocalName -ne 'c') { continue }
                        $address = $cell.GetAttribute('r')
                        if ($address -cnotmatch '^([A-Z]+)[0-9]+$') { throw 'Invalid cell address' }
                        $column = $Matches[1]
                        if ($column -cnotin $Columns) { continue }
                        if ($values.ContainsKey($column) -or $null -ne $cell.SelectSingleNode('./*[local-name()="f"]')) { throw 'Duplicate or formula cell' }
                        $v = $cell.SelectSingleNode('./*[local-name()="v"]')
                        $value = if ($null -ne $v) { $v.InnerText } else { '' }
                        switch ($cell.GetAttribute('t')) {
                            's' {
                                $index = 0
                                if (![int]::TryParse($value, [ref]$index) -or $index -lt 0 -or $index -ge $strings.Count) { throw 'Bad string index' }
                                $value = $strings[$index]
                            }
                            'inlineStr' { $value = ($cell.SelectNodes('.//*[local-name()="t"]') | ForEach-Object { $_.InnerText }) -join '' }
                            '' {}
                            'n' {}
                            default { throw 'Unsupported selected cell type' }
                        }
                        $values[$column] = $value
                    }
                    & $Consume $seen $values
                } finally { $sub.Dispose() }
            }
            if ($seen -ne $ExpectedRows) { throw "Unexpected row count: $seen" }
        } finally { $reader.Dispose() }
    } finally { $archive.Dispose() }
}
New-Item -ItemType Directory -Path $root | Out-Null
try {
    $pins = @{
        tbcl = '9fe857fb31b0dc4599ec1d422880240e82f6953bcf19bd35af169f8585395911'
        frequency = 'bfd3b73938e115ae39a44c5e11c97135c09939cf598157cb2fe0b33c4302de75'
    }
    foreach ($label in $urls.Keys) {
        $path = Join-Path $root "$label.xlsx"
        Get-PublicWorkbook $urls[$label] $path
        $digest = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($digest -cne $pins[$label]) { throw "Pinned source changed: $label" }
        Write-Output "PINNED_SOURCE label=$label sha256=$digest"
    }
    $words = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $rawPath = Join-Path $root 'official.tsv'
    $utf8 = [Text.UTF8Encoding]::new($false, $true)
    $writer = [IO.StreamWriter]::new($rawPath, $false, $utf8)
    try {
        Read-MainRows (Join-Path $root 'tbcl.xlsx') 13291 @('B','D','E') {
            param($n, $v)
            if ($n -eq 1) {
                Require-Header $v.B '詞語' 'TBCL:B'
                Require-Header $v.D '注音' 'TBCL:D'
                Require-Header $v.E '漢語拼音' 'TBCL:E'
                return
            }
            $word = [string]$v.B
            # Keep record accounting; unsupported embedded separators become
            # empty fields and are explicitly excluded by the Rust adapter.
            $fields = @($word, [string]$v.D, [string]$v.E)
            if (($fields -join '') -match '[\t\r\n]') { $fields = @('', '', '') }
            $writer.WriteLine(($fields -join "`t"))
            if ($fields[0].Length -gt 0) { [void]$words.Add($fields[0]) }
        }
    } finally { $writer.Dispose() }
    $counts = [Collections.Generic.Dictionary[string,long]]::new([StringComparer]::Ordinal)
    $duplicates = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    Read-MainRows (Join-Path $root 'frequency.xlsx') 163702 @('B','L') {
        param($n, $v)
        if ($n -eq 1) {
            Require-Header $v.B '詞' 'frequency:B'
            Require-Header $v.L '每百萬詞頻 (平均)' 'frequency:L'
            return
        }
        $word = [string]$v.B
        if (!$words.Contains($word)) { return }
        $number = 0D
        if (![decimal]::TryParse([string]$v.L, [Globalization.NumberStyles]::Float, [Globalization.CultureInfo]::InvariantCulture, [ref]$number) -or $number -lt 0 -or $number -gt 1000000) {
            throw 'Invalid selected frequency'
        }
        if (!$counts.TryAdd($word, [long][decimal]::Round($number * 1000, 0, [MidpointRounding]::ToEven))) {
            [void]$duplicates.Add($word)
        }
    }
    foreach ($word in $duplicates) { [void]$counts.Remove($word) }
    $freqPath = Join-Path $root 'frequency.tsv'
    $keys = [string[]]@($counts.Keys)
    [Array]::Sort($keys, [StringComparer]::Ordinal)
    $writer = [IO.StreamWriter]::new($freqPath, $false, $utf8)
    try {
        foreach ($word in $keys) { $writer.WriteLine("$word`t$($counts[$word])") }
    } finally { $writer.Dispose() }
    Write-Output "NORMALIZED_FREQUENCY matched=$($counts.Count) ambiguous_excluded=$($duplicates.Count) unit=milli-per-million"
    $rawHash = (Get-FileHash -LiteralPath $rawPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $freqHash = (Get-FileHash -LiteralPath $freqPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $tsv = Join-Path $root 'words.tsv'
    cargo run --locked --release -p moxu-resources --bin import_naer -- $rawPath $rawHash $freqPath $freqHash $tsv
    if ($LASTEXITCODE -ne 0) { throw 'NAER normalization failed' }
    $pack = Join-Path $root 'pack'
    cargo run --locked --release -p moxu-resources --bin compile_resource -- $tsv $pack naer-tbcl2026 NAER-TBCL2026+frequency CC-BY
    if ($LASTEXITCODE -ne 0) { throw 'NAER compilation failed' }
    $manifestHash = (Get-FileHash -LiteralPath (Join-Path $pack 'manifest.mxr') -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Output "NAER_PACK manifest_sha256=$manifestHash"
    $registry = Join-Path $root 'word-registry'
    cargo run --locked --release -p moxu-resources --example naer_pack_smoke -- $pack $manifestHash $tsv $registry
    if ($LASTEXITCODE -ne 0) { throw 'NAER verified pack lookup failed' }
    Write-Output 'NAER pinned source normalization and compilation: PASS (development staging only)'
    # One combined milestone, reuse the already compiled word pack.
    # Both derived digests were independently observed in prior successful runs.
    if ($manifestHash -cne '58a73369bcd86c5144c94c655e30da2ea45bcfee3c415c977ba36acccde4e6eb') { throw 'Derived NAER manifest changed' }
    $zip = Join-Path $root 'Unihan.zip'
    Get-PublicWorkbook 'https://www.unicode.org/Public/17.0.0/ucd/Unihan.zip' $zip
    if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant() -cne 'f7a48b2b545acfaa77b2d607ae28747404ce02baefee16396c5d2d7a8ef34b5e') { throw 'Unicode archive hash mismatch' }
    # Exact archive hash checked before extracting the single required part.
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    $data = Join-Path $root 'Unihan_Readings.txt'
    try {
        $entry = $archive.GetEntry('Unihan_Readings.txt')
        if ($null -eq $entry -or $entry.Length -gt 64MB) { throw 'Invalid readings entry' }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $data)
    } finally { $archive.Dispose() }
    $sourceHash = (Get-FileHash -LiteralPath $data -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($sourceHash -cne '575e69c9ad85a4737a889a4f94cbd987042a90a1a6cc16dd3f4ed995c715b17c') { throw 'Unicode readings hash mismatch' }
    $catalog = Join-Path $root 'catalog'
    cargo run --locked --release -p moxu-resources --bin import_unihan -- $data $sourceHash unicode-17.0.0 Unicode-3.0 $catalog
    if ($LASTEXITCODE -ne 0) { throw 'Unicode compile failed' }
    $catalogHash = (Get-FileHash -LiteralPath (Join-Path $catalog 'catalog.mxu') -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($catalogHash -cne 'eebfdeabaaf2d6020a2045cd74038ab1e08b0cb5e8a1a79cbeea43b0764255ff') { throw 'Derived Unicode catalog changed' }
    cargo build --locked --release -p moxu-resources --example combined_pack_smoke
    if ($LASTEXITCODE -ne 0) { throw 'Combined worker build failed' }
    $exe = (Resolve-Path 'target/release/examples/combined_pack_smoke.exe').Path
    $combinedRegistry = Join-Path $root 'combined-registry'
    $process = Start-Process -FilePath $exe -ArgumentList @(('"' + $catalog + '"'), $catalogHash, ('"' + $pack + '"'), $manifestHash, ('"' + $combinedRegistry + '"')) -NoNewWindow -PassThru
    $peakWS = 0L
    $peakPrivate = 0L
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while (!$process.HasExited) {
        try {
            $process.Refresh()
            $peakWS = [Math]::Max($peakWS, $process.PeakWorkingSet64)
            $peakPrivate = [Math]::Max($peakPrivate, $process.PrivateMemorySize64)
        } catch { if (!$process.HasExited) { throw } }
        if ($clock.Elapsed.TotalSeconds -gt 120) { $process.Kill(); $process.WaitForExit(); throw 'Combined worker timeout' }
        Start-Sleep -Milliseconds 10
    }
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) { throw 'Combined worker acceptance failed' }
    Write-Output "COMBINED_MEMORY sampled_peak_ws_bytes=$peakWS sampled_peak_private_bytes=$peakPrivate"
    if ($env:CONTEXT_SOURCE -eq 'true') {
        # Pin the source observed in successful development run 52718770443.
        # A weekly update must be reviewed explicitly, never silently adopted.
        # These pins are reproducibility controls, NOT release approval.
        $archivePath = Join-Path $root 'cmn_sentences_detailed.tsv.bz2'
        Get-PublicWorkbook 'https://downloads.tatoeba.org/exports/per_language/cmn/cmn_sentences_detailed.tsv.bz2' $archivePath
        $compressedHash = (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
        Write-Output "CONTEXT_ARCHIVE bytes=$((Get-Item -LiteralPath $archivePath).Length) sha256=$compressedHash"
        if ($compressedHash -cne '75c63bf363f524c806fb4a62f25f7764fba047140cb52f8d4a54ed3443111ca3') {
            throw 'Pinned Tatoeba archive changed or is unavailable; review source version before updating the pin'
        }
        # 7-Zip is already installed on the Windows hosted runner. Stream
        # stdout directly as bytes, never extract archive-supplied paths.
        $seven = Join-Path $env:ProgramFiles '7-Zip/7z.exe'
        if (!(Test-Path -LiteralPath $seven -PathType Leaf)) { throw '7-Zip unavailable' }
        $info = [Diagnostics.ProcessStartInfo]::new()
        $info.FileName = $seven
        $info.UseShellExecute = $false
        $info.RedirectStandardOutput = $true
        $info.ArgumentList.Add('e')
        $info.ArgumentList.Add('-so')
        $info.ArgumentList.Add('-bd')
        $info.ArgumentList.Add('-y')
        $info.ArgumentList.Add($archivePath)
        $corpus = Join-Path $root 'cmn.tsv'
        $decoder = [Diagnostics.Process]::Start($info)
        $deadline = [Threading.CancellationTokenSource]::new([TimeSpan]::FromSeconds(120))
        $out = $null
        try {
            $out = [IO.File]::Open($corpus, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
            $buffer = [byte[]]::new(65536)
            $total = 0L
            while (($count = $decoder.StandardOutput.BaseStream.ReadAsync($buffer, 0, $buffer.Length, $deadline.Token).GetAwaiter().GetResult()) -gt 0) {
                $total += $count
                if ($total -gt 32MB) { throw 'Expanded corpus exceeds bound' }
                $out.Write($buffer, 0, $count)
            }
            if (!$decoder.WaitForExit(5000) -or $decoder.ExitCode -ne 0 -or $total -eq 0) { throw 'Corpus decompression failed' }
        } finally {
            if ($null -ne $out) { $out.Dispose() }
            if (!$decoder.HasExited) { $decoder.Kill(); $decoder.WaitForExit() }
            $decoder.Dispose()
            $deadline.Dispose()
        }
        $corpusHash = (Get-FileHash -LiteralPath $corpus -Algorithm SHA256).Hash.ToLowerInvariant()
        Write-Output "CONTEXT_SOURCE bytes=$total sha256=$corpusHash license=CC-BY-2.0-FR approval=development-only"
        if ($corpusHash -cne '9c0c52aa84bd664e40840fe969e1a5c43cba6ac60a781623a63af562e54dd458') {
            throw 'Pinned Tatoeba expanded source changed'
        }
        $prepared = Join-Path $root 'prepared'
        cargo run --locked --release -p moxu-resources --bin prepare_corpus -- $corpus $corpusHash $pack $manifestHash $prepared
        if ($LASTEXITCODE -ne 0) { throw 'Corpus preparation failed' }
        $train = Join-Path $prepared 'train.tsv'
        $held = Join-Path $prepared 'holdout.tsv'
        $trainHash = (Get-FileHash -LiteralPath $train -Algorithm SHA256).Hash.ToLowerInvariant()
        $heldHash = (Get-FileHash -LiteralPath $held -Algorithm SHA256).Hash.ToLowerInvariant()
        $attributionHash = (Get-FileHash -LiteralPath (Join-Path $prepared 'attribution.tsv') -Algorithm SHA256).Hash.ToLowerInvariant()
        # These derived identities were observed in 52718770443. Refuse
        # accidental benchmark drift even when the source bytes still match.
        if ($trainHash -cne 'a30e5404f8655a31fb12b2c5d3f052865df91bde50b62770a6dd24d1d27c5d3e' -or
            $heldHash -cne 'f7526119b88304953ac0c9016c67533d00cd2106f6a46f1e6b292bf26c672fbf' -or
            $attributionHash -cne '1a29e7d73a1f7569df6ffa3186df166f27349676a1b6f7323ab9a82cf6d32233') {
            throw 'Pinned prepared context artifacts changed; review preprocessing revision'
        }
        $contextTable = Join-Path $root 'context.tsv'
        cargo run --locked --release -p moxu-resources --bin compile_context -- $train $trainHash $contextTable
        if ($LASTEXITCODE -ne 0) { throw 'Context compilation failed' }
        $modelHash = (Get-FileHash -LiteralPath $contextTable -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($modelHash -cne '726d15e9bc1bab5db39d1c1b8b609fb73346a0c95d407761f3ac6d795af0cd10') {
            throw 'Pinned context model changed; review compilation revision'
        }
        $evaluationRegistry = Join-Path $root 'context-registry'
        cargo run --locked --release -p moxu-resources --example context_holdout -- $catalog $catalogHash $pack $manifestHash $tsv $held $heldHash $contextTable $modelHash $evaluationRegistry
        if ($LASTEXITCODE -ne 0) { throw 'Context holdout evaluation failed' }
        Write-Output 'CONTEXT_MILESTONE: PASS (measurement only; source preservation, attribution and language-quality review remain open)'
        if ($ExportRoot) {
            foreach ($name in @('catalog','words','context.tsv')) {
                if (Test-Path -LiteralPath (Join-Path $ExportRoot $name)) { throw 'Resident export destination already exists' }
            }
            Copy-Item -LiteralPath $catalog -Destination (Join-Path $ExportRoot 'catalog') -Recurse
            Copy-Item -LiteralPath $pack -Destination (Join-Path $ExportRoot 'words') -Recurse
            Copy-Item -LiteralPath $contextTable -Destination (Join-Path $ExportRoot 'context.tsv')
            'NATIVE_RESIDENT_EXPORT catalog=true words=true context=true'
        }
    }


} finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}
