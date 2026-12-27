param(
    [Parameter(Mandatory=$true)][string]$Direction,
    [Parameter(Mandatory=$true)][string]$Destination
)
$ErrorActionPreference = 'Stop'
$config = Get-Content (Join-Path $PSScriptRoot 'models.json') -Raw | ConvertFrom-Json
$item = $config | Where-Object direction -eq $Direction
if (!$item -or @($item).Count -ne 1) { throw 'unknown direction' }
New-Item -ItemType Directory -Force $Destination | Out-Null
$tree = Invoke-RestMethod "https://huggingface.co/api/models/$($item.repo)/tree/$($item.revision)?recursive=true&expand=true"
$files = @(
    @{ source='onnx/encoder_model_quantized.onnx'; target='encoder.onnx'; expected=$item.encoder_sha256; max=100MB },
    @{ source='onnx/decoder_model_quantized.onnx'; target='decoder.onnx'; expected=$item.decoder_sha256; max=250MB },
    @{ source='source.spm'; target='source.spm'; expected=$item.source_sha256; max=4MB },
    @{ source='target.spm'; target='target.spm'; expected=$item.target_sha256; max=4MB },
    @{ source='vocab.json'; target='vocab.json'; expected=$item.vocab_sha256; max=8MB }
)
foreach ($f in $files) {
    $meta = @($tree | Where-Object path -eq $f.source)
    if ($meta.Count -ne 1 -or $meta[0].size -le 0 -or $meta[0].size -gt $f.max) { throw "invalid model metadata: $($f.source)" }
    $dest = Join-Path $Destination $f.target
    $url = "https://huggingface.co/$($item.repo)/resolve/$($item.revision)/$($f.source)"
    Invoke-WebRequest -Uri $url -OutFile $dest -TimeoutSec 180
    if ((Get-Item $dest).Length -ne $meta[0].size) { throw "size mismatch: $($f.source)" }
    $sha = (Get-FileHash $dest -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($f.source.EndsWith('.onnx') -or $meta[0].lfs) {
        $lfsSha = $meta[0].lfs.oid
        if (!$lfsSha) { $lfsSha = $meta[0].lfs.sha256 }
        if (!$lfsSha -or $sha -ne $lfsSha) { throw "LFS hash mismatch: $($f.source)" }
    }
    if (!$f.expected -or $sha -ne $f.expected) { throw "pinned hash mismatch: $($f.source)" }
    "MODEL_FILE $Direction $($item.revision) $($f.source) $((Get-Item $dest).Length) $sha"
}
