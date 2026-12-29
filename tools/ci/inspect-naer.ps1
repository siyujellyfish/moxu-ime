# Explicit public-source inspection, not a corpus importer or approval gate.
# Uses Windows PowerShell/.NET only; never opens Excel or executes workbook content.
$ErrorActionPreference = 'Stop'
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
function Safe-Text([string] $Value) {
    # Avoid CI command injection/control sequences and avoid dumping the corpus.
    $clean = [regex]::Replace($Value, '[\p{Cc}\p{Cf}]', ' ')
    if ($clean.Length -gt 160) { $clean = $clean.Substring(0, 160) }
    return $clean
}
function Inspect-Workbook([string] $Path, [string] $Label) {
    $archive = [IO.Compression.ZipFile]::OpenRead($Path)
    try {
        if ($archive.Entries.Count -gt 512) { throw 'Too many ZIP entries' }
        $total = 0L
        $names = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
        foreach ($entry in $archive.Entries) {
            if (!$names.Add($entry.FullName)) { throw 'Duplicate ZIP entry' }
            $total += $entry.Length
            if ($total -gt 256MB -or $entry.Length -gt $xmlLimit) { throw 'Expanded ZIP exceeds bounds' }
        }
        $book = Read-Part $archive 'xl/workbook.xml'
        $rels = Read-Part $archive 'xl/_rels/workbook.xml.rels'
        $sheetList = @($book.SelectNodes('//*[local-name()="sheet"]'))
        if ($sheetList.Count -lt 1 -or $sheetList.Count -gt 32) { throw 'Unexpected worksheet count' }
        $samples = [Collections.Generic.List[object]]::new()
        $needed = [Collections.Generic.HashSet[int]]::new()
        foreach ($sheet in $sheetList) {
            $id = $sheet.GetAttribute('id', 'http://schemas.openxmlformats.org/officeDocument/2006/relationships')
            $relation = @($rels.SelectNodes('//*[local-name()="Relationship"]') | Where-Object { $_.GetAttribute('Id') -ceq $id })
            if ($relation.Count -ne 1 -or $relation[0].GetAttribute('TargetMode') -ceq 'External' -or !$relation[0].GetAttribute('Type').EndsWith('/worksheet')) { throw 'Invalid worksheet relationship' }
            $target = $relation[0].GetAttribute('Target')
            if ($target -cmatch '^/xl/worksheets/sheet[0-9]+\.xml$') { $part = $target.TrimStart('/') }
            elseif ($target -cmatch '^worksheets/sheet[0-9]+\.xml$') { $part = 'xl/' + $target }
            else { throw 'Unsupported worksheet part path' }
            $name = Safe-Text $sheet.GetAttribute('name')
            Write-Output "SOURCE_SHEET label=$Label name=$name part=$part"
            $reader = Open-Part $archive $part
            try {
                $seenRows = 0
                while ($reader.Read()) {
                    if ($reader.NodeType -ne [Xml.XmlNodeType]::Element) { continue }
                    if ($reader.LocalName -eq 'dimension') {
                        $dimension = Safe-Text $reader.GetAttribute('ref')
                        Write-Output "SOURCE_DIMENSION label=$Label sheet=$name range=$dimension"
                    }
                    if ($reader.LocalName -ne 'row') { continue }
                    $seenRows++
                    if ($seenRows -gt 3) { break }
                    $sub = $reader.ReadSubtree()
                    try {
                        $row = [Xml.XmlDocument]::new()
                        $row.XmlResolver = $null
                        $row.Load($sub)
                        $cells = @($row.SelectNodes('//*[local-name()="c"]') | Select-Object -First 24)
                        foreach ($cell in $cells) {
                            $address = Safe-Text $cell.GetAttribute('r')
                            $kind = $cell.GetAttribute('t')
                            $valueNode = $cell.SelectSingleNode('./*[local-name()="v"]')
                            $value = if ($null -ne $valueNode) { $valueNode.InnerText } else { '' }
                            if ($kind -eq 'inlineStr') {
                                $value = ($cell.SelectNodes('.//*[local-name()="t"]') | ForEach-Object { $_.InnerText }) -join ''
                            }
                            if ($kind -eq 's') {
                                $index = 0
                                if (![int]::TryParse($value, [ref]$index) -or $index -lt 0 -or $index -ge 1000000) { throw 'Bad shared string index' }
                                [void]$needed.Add($index)
                            }
                            $samples.Add([pscustomobject]@{ Sheet=$name; Cell=$address; Kind=$kind; Value=$value })
                        }
                    } finally { $sub.Dispose() }
                }
            } finally { $reader.Dispose() }
        }
        $resolved = @{}
        if ($needed.Count -gt 0) {
            $reader = Open-Part $archive 'xl/sharedStrings.xml'
            try {
                $index = -1
                while ($reader.Read()) {
                    if ($reader.NodeType -ne [Xml.XmlNodeType]::Element -or $reader.LocalName -ne 'si') { continue }
                    $index++
                    if ($index -ge 1000000) { throw 'Shared string scan limit' }
                    if (!$needed.Contains($index)) { continue }
                    $sub = $reader.ReadSubtree()
                    try {
                        $doc = [Xml.XmlDocument]::new()
                        $doc.XmlResolver = $null
                        $doc.Load($sub)
                        $resolved[$index] = ($doc.SelectNodes('//*[local-name()="t"]') | ForEach-Object { $_.InnerText }) -join ''
                    } finally { $sub.Dispose() }
                    if ($resolved.Count -eq $needed.Count) { break }
                }
            } finally { $reader.Dispose() }
            if ($resolved.Count -ne $needed.Count) { throw 'Unresolved shared strings' }
        }
        foreach ($sample in $samples) {
            $value = if ($sample.Kind -eq 's') { $resolved[[int]$sample.Value] } else { $sample.Value }
            Write-Output "SOURCE_CELL label=$Label sheet=$($sample.Sheet) cell=$($sample.Cell) kind=$($sample.Kind) value=$(Safe-Text $value)"
        }
    } finally { $archive.Dispose() }
}
New-Item -ItemType Directory -Path $root | Out-Null
try {
    $failures = @()
    foreach ($label in $urls.Keys) {
        try {
            $path = Join-Path $root "$label.xlsx"
            Get-PublicWorkbook $urls[$label] $path
            $digest = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
            Write-Output "SOURCE_ARTIFACT label=$label bytes=$((Get-Item -LiteralPath $path).Length) sha256=$digest"
            Inspect-Workbook $path $label
            Write-Output "SOURCE_INSPECTION label=$label PASS"
        } catch {
            Write-Output "SOURCE_INSPECTION label=$label FAILED reason=$(Safe-Text $_.Exception.Message)"
            $failures += $label
        }
    }
    if ($failures.Count -ne 0) { throw ('Source inspection incomplete: ' + ($failures -join ', ')) }
    Write-Output 'NAER source inspection: PASS (not approval or normalized import)'
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}
