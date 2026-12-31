param([Parameter(Mandatory)][string]$Root)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') { throw 'Windows x64 CI required' }
if (Test-Path -LiteralPath $Root) { throw 'Require fresh staging directory' }
$pin = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'mozilla-models.json') -Raw | ConvertFrom-Json
$base = 'https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/'
New-Item -ItemType Directory -Path $Root | Out-Null
foreach ($model in $pin.models) {
    $dir = Join-Path $Root $model.direction
    New-Item -ItemType Directory -Path $dir | Out-Null
    $files = @{}
    foreach ($file in $model.files) {
        $dst = Join-Path $dir $file.filename
        $gz = "$dst.gz"
        Invoke-WebRequest ($base + $file.registry_path) -OutFile $gz -TimeoutSec 120
        $inputStream = [IO.File]::OpenRead($gz)
        try {
            $z = [IO.Compression.GZipStream]::new($inputStream, [IO.Compression.CompressionMode]::Decompress)
            try {
                $out = [IO.File]::Create($dst)
                try {
                    $buffer = [byte[]]::new(65536)
                    $total = 0L
                    while (($n = $z.Read($buffer, 0, $buffer.Length)) -gt 0) {
                        $total += $n
                        if ($total -gt $file.bytes) { throw 'Model file exceeds pinned size' }
                        $out.Write($buffer, 0, $n)
                    }
                } finally { $out.Dispose() }
            } finally { $z.Dispose() }
        } finally { $inputStream.Dispose() }
        if ((Get-Item -LiteralPath $dst).Length -ne $file.bytes -or (Get-FileHash -LiteralPath $dst -Algorithm SHA256).Hash.ToLowerInvariant() -cne $file.sha256) {
            throw "Asset identity mismatch: $($model.direction) $($file.role)"
        }
        Write-Output "VERIFIED_ASSET $($model.direction) $($file.role) $($file.bytes) $($file.sha256)"
        Remove-Item -LiteralPath $gz
        $files[$file.role] = $file.filename
    }
    if ($files.Count -ne 4) { throw 'Missing model role' }
    # BatchingPool reserves pivot slack: floor(maxLengthBreak * maxLengthFactor).
    # Keep all other inference knobs fixed for the comparison.
    $maxLengthBreak = 128
    $maxLengthFactor = 2.0
    $miniBatchWords = 256
    if ($miniBatchWords -lt [Math]::Floor($maxLengthBreak * $maxLengthFactor)) {
        throw 'Bergamot batching budget does not cover pivot slack'
    }
    Write-Output "BATCH_CONFIG $($model.direction) max_break=$maxLengthBreak factor=$maxLengthFactor batch_words=$miniBatchWords"
    $config = @"
relative-paths: true
models:
- $($files.model)
vocabs:
- $($files.srcvocab)
- $($files.trgvocab)
shortlist:
- $($files.lex)
- false
beam-size: 1
normalize: 1.0
word-penalty: 0
max-length-break: $maxLengthBreak
mini-batch-words: $miniBatchWords
workspace: 128
max-length-factor: $($maxLengthFactor.ToString("0.0", [Globalization.CultureInfo]::InvariantCulture))
skip-cost: true
cpu-threads: 0
quiet: true
quiet-translation: true
gemm-precision: int8shiftAlphaAll
"@
    [IO.File]::WriteAllText((Join-Path $dir 'config.yml'), $config, [Text.UTF8Encoding]::new($false))
}
