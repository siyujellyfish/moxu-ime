# Explicit development milestone; exact hashes observed in 52736985096, not distribution approval.
param([string]$ExportRoot)
$ErrorActionPreference = 'Stop'
if ($ExportRoot -and ($env:CI -ne 'true' -or $env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64' -or !(Test-Path -LiteralPath $ExportRoot -PathType Container))) { throw 'Resident symbol export requires disposable CI staging' }
$limit = 64MB
$root = Join-Path $env:RUNNER_TEMP ('moxu-symbols-' + [guid]::NewGuid().ToString('N'))
$utf8 = [Text.UTF8Encoding]::new($false, $true)
function Get-SymbolSource([string] $Url, [string] $Path) {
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

function Require-Hash([string] $Path, [string] $Expected) {
    $actual = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -cne $Expected) { throw "Pinned symbol artifact changed: $([IO.Path]::GetFileName($Path))" }
}

function Scalar-Hex([string] $Value) {
    $parts = [Collections.Generic.List[string]]::new()
    for ($i = 0; $i -lt $Value.Length; $i++) {
        $cp = [char]::ConvertToUtf32($Value, $i)
        if ($cp -gt 0xFFFF) { $i++ }
        $parts.Add($cp.ToString('X'))
    }
    return ($parts -join ' ')
}
function Without-VS16([string] $Hex) {
    return (($Hex -split ' ' | Where-Object { $_ -cne 'FE0F' }) -join ' ')
}
New-Item -ItemType Directory -Path $root | Out-Null
try {
    $emoji = Join-Path $root 'emoji-test.txt'
    $zip = Join-Path $root 'cldr-common-48.zip'
    Get-SymbolSource 'https://www.unicode.org/Public/17.0.0/emoji/emoji-test.txt' $emoji
    Get-SymbolSource 'https://unicode.org/Public/cldr/48/cldr-common-48.zip' $zip
    foreach ($path in @($emoji, $zip)) {
        Write-Output "SYMBOL_SOURCE file=$([IO.Path]::GetFileName($path)) bytes=$((Get-Item -LiteralPath $path).Length) sha256=$((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant())"
    }
    if ((Get-Item -LiteralPath $emoji).Length -gt 2MB) { throw 'Emoji source too large' }
    Require-Hash $emoji '1d8a944f88d7952f7ef7c5167fef3c67995bcae24543949710231b03a201acda'
    Require-Hash $zip '06c7c698d6fd8d67cefac15a0206b0109b00e0ef1636f86f84449fa959561f74'
    $expectedXml = @{
        'common/annotations/zh_Hant.xml' = '1aa9491be56437a69b1b9833dc84ec65a38fcce093810bf60ed64f179e5dfcd9'
        'common/annotationsDerived/zh_Hant.xml' = '4f4352976216414cce16621bd18ea5180a956857139b5c70db014508a5996277'
    }
    $full = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $qualified = [Collections.Generic.Dictionary[string,string]]::new([StringComparer]::Ordinal)
    $ambiguous = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($line in [IO.File]::ReadLines($emoji, $utf8)) {
        if ($line -notmatch '^\s*([0-9A-F ]+)\s*;\s*fully-qualified\s*#') { continue }
        $hex = (($Matches[1].Trim() -split '\s+') | ForEach-Object { [Convert]::ToInt32($_, 16).ToString('X') }) -join ' '
        if (!$full.Add($hex)) { throw 'Duplicate fully-qualified sequence' }
        $key = Without-VS16 $hex
        if (!$qualified.TryAdd($key, $hex)) { [void]$ambiguous.Add($key) }
    }
    if ($full.Count -lt 3000 -or $full.Count -gt 6000) { throw 'Unexpected Emoji coverage' }
    $rows = [Collections.Generic.Dictionary[string,int]]::new([StringComparer]::Ordinal)
    $coverage = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $unmatched = 0
    $skipped = 0
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        foreach ($part in @('common/annotations/zh_Hant.xml', 'common/annotationsDerived/zh_Hant.xml')) {
            $entry = $archive.GetEntry($part)
            if ($null -eq $entry -or $entry.Length -gt 8MB) { throw "Missing or oversized annotation: $part" }
            $bytes = [IO.MemoryStream]::new()
            $stream = $entry.Open()
            try {
                $buffer = [byte[]]::new(65536)
                while (($count = $stream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                    if ($bytes.Length + $count -gt 8MB) { throw 'XML expansion limit' }
                    $bytes.Write($buffer, 0, $count)
                }
                $data = $bytes.ToArray()
            } finally { $stream.Dispose(); $bytes.Dispose() }
            $digest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($data)).ToLowerInvariant()
            Write-Output "SYMBOL_XML part=$part bytes=$($data.Length) sha256=$digest"
            if ($digest -cne $expectedXml[$part]) { throw "Pinned locale XML changed: $part" }
            # LDML includes an external DOCTYPE. Ignore it entirely; no
            # external resolver, entity expansion, file extraction or fallback.
            $settings = [Xml.XmlReaderSettings]::new()
            $settings.DtdProcessing = [Xml.DtdProcessing]::Ignore
            $settings.XmlResolver = $null
            $settings.MaxCharactersInDocument = 8MB
            $settings.CloseInput = $true
            $reader = [Xml.XmlReader]::Create([IO.MemoryStream]::new($data, $false), $settings)
            $doc = [Xml.XmlDocument]::new()
            $doc.XmlResolver = $null
            try { $doc.Load($reader) } finally { $reader.Dispose() }
            if ($doc.SelectSingleNode('/ldml/identity/language').GetAttribute('type') -cne 'zh' -or
                $doc.SelectSingleNode('/ldml/identity/script').GetAttribute('type') -cne 'Hant') { throw 'Unexpected locale' }
            foreach ($node in $doc.SelectNodes('/ldml/annotations/annotation')) {
                $tts = $node.GetAttribute('type') -ceq 'tts'
                # Derived names cover variants without multiplying keywords.
                if (!$tts -and $part.Contains('annotationsDerived/')) { continue }
                if ($node.GetAttribute('alt') -ne '' -or $node.InnerText -eq '↑↑↑') { $skipped++; continue }
                $hex = Scalar-Hex ($node.GetAttribute('cp'))
                if ($full.Contains($hex)) { $surface = $hex }
                else {
                    $key = Without-VS16 $hex
                    if ($ambiguous.Contains($key) -or !$qualified.ContainsKey($key)) { $unmatched++; continue }
                    $surface = $qualified[$key]
                }
                $labels = if ($tts) { @($node.InnerText) } else { $node.InnerText.Split('|') }
                foreach ($label in $labels) {
                    $word = $label.Trim()
                    if ($word.Length -eq 0 -or $word -match '[\p{Cc}\p{Cf}]' -or $utf8.GetByteCount($word) -gt 256) { $skipped++; continue }
                    $row = "$word`temoji`t$surface"
                    $score = if ($tts) { 120 } else { 100 }
                    if (!$rows.ContainsKey($row) -or $rows[$row] -lt $score) { $rows[$row] = $score }
                    [void]$coverage.Add($surface)
                    if ($rows.Count -gt 19998) { throw 'Alias budget exceeded' }
                }
            }
        }
    } finally { $archive.Dispose() }
    # Independently authored special-symbol aliases, not CLDR frequencies.
    $rows["星星`tsymbol`t2605"] = 120
    $rows["星星`tsymbol`t2606"] = 100
    $allowed = Join-Path $root 'symbols.txt'
    [IO.File]::WriteAllText($allowed, "2605`n2606`n", $utf8)
    $alias = Join-Path $root 'aliases.tsv'
    $keys = [string[]]@($rows.Keys)
    [Array]::Sort($keys, [StringComparer]::Ordinal)
    $writer = [IO.StreamWriter]::new($alias, $false, $utf8)
    try {
        foreach ($key in $keys) { $writer.Write("$key`t$($rows[$key])`n") }
    } finally { $writer.Dispose() }
    Write-Output "SYMBOL_COVERAGE fully_qualified=$($full.Count) covered=$($coverage.Count) unmatched_annotations=$unmatched skipped=$skipped aliases=$($rows.Count)"
    if ($full.Count -ne 3944 -or $coverage.Count -ne 3944 -or $rows.Count -ne 8466) { throw 'Pinned symbol coverage changed' }
    Require-Hash $allowed '75e309ae949e2d8f0989a2e959a88e4734c24b55d4b3c4995667871ac3849c57'
    Require-Hash $alias '6ca21c74708f76433031b4b0e808266e3bf2fccc9e483cdfffeb7372761314f5'
    $tsv = Join-Path $root 'symbols.tsv'
    cargo run --locked --release -p moxu-resources --bin import_symbols -- $emoji $allowed $alias $tsv
    if ($LASTEXITCODE -ne 0) { throw 'Symbol import failed' }
    Require-Hash $tsv '9b46ace4be0b9d7bfc419e84cffe192c901275724d09b66f007804c1e510c9d8'
    $pack = Join-Path $root 'pack'
    cargo run --locked --release -p moxu-resources --bin compile_resource -- $tsv $pack cldr48-emoji17 CLDR48+Unicode17 Unicode-3.0
    if ($LASTEXITCODE -ne 0) { throw 'Symbol pack compile failed' }
    $hash = (Get-FileHash -LiteralPath (Join-Path $pack 'manifest.mxr') -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($hash -cne 'd9ad79806737142a032c084450019f0e6432a00a3820e23451ca87f5b99cb539') { throw 'Pinned symbol manifest changed' }
    cargo run --locked --release -p moxu-resources --example symbol_pack_smoke -- $pack $hash
    if ($LASTEXITCODE -ne 0) { throw 'Symbol lookup failed' }
    Write-Output "SYMBOL_PACK manifest_sha256=$hash (development staging only)"
    if ($ExportRoot) {
        $destination = Join-Path $ExportRoot 'symbols'
        if (Test-Path -LiteralPath $destination) { throw 'Resident symbol export destination already exists' }
        Copy-Item -LiteralPath $pack -Destination $destination -Recurse
        'NATIVE_RESIDENT_EXPORT symbols=true'
    }
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}
