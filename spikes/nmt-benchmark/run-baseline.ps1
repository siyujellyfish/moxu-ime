param([Parameter(Mandatory)][string]$Root)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') { throw 'Windows x64 CI required' }
. (Join-Path $PSScriptRoot 'measure.ps1')
$marian = (Resolve-Path (Join-Path $PSScriptRoot '../marian')).Path
$fixture = (Resolve-Path (Join-Path $PSScriptRoot 'corpus.tsv')).Path
"CORPUS_SHA256 $((Get-FileHash -LiteralPath $fixture).Hash.ToLowerInvariant())"
$zip = Join-Path $Root 'ort.zip'
Invoke-WebRequest 'https://github.com/microsoft/onnxruntime/releases/download/v1.22.1/onnxruntime-win-x64-1.22.1.zip' -OutFile $zip -TimeoutSec 180
if ((Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant() -cne '855276cd4be3cda14fe636c69eb038d75bf5bcd552bda1193a5d79c51f436dfe') { throw 'runtime hash mismatch' }
Expand-Archive $zip (Join-Path $Root 'ort')
$dll = Join-Path $Root 'ort/onnxruntime-win-x64-1.22.1/lib/onnxruntime.dll'
$env:OMP_NUM_THREADS = '2'
$env:MKL_NUM_THREADS = '2'
$env:TOKENIZERS_PARALLELISM = 'false'
$env:CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS = 'fallback'
& rustup toolchain install 1.88.0 --profile minimal
if ($LASTEXITCODE -ne 0) { throw 'Rust toolchain failed' }
& cargo +1.88.0 build --manifest-path (Join-Path $marian 'Cargo.toml') --release --locked
if ($LASTEXITCODE -ne 0) { throw 'Marian build failed' }
$exe = (Resolve-Path (Join-Path $marian 'target/release/moxu-marian-spike.exe')).Path
foreach ($file in @($exe,$dll)) { "BASELINE_RUNTIME $file $((Get-Item -LiteralPath $file).Length) $((Get-FileHash -LiteralPath $file).Hash.ToLowerInvariant())" }
$failures = @()
foreach ($direction in @('zh-en','en-zh')) {
    $dir = Join-Path $Root "old-$direction"
    try {
        & (Join-Path $marian 'fetch-model.ps1') $direction $dir
        Measure-Assets 'OPUS' $direction $dir $Root
        Measure-Worker 'OPUS' $direction $exe @(('"' + $dll + '"'),('"' + $dir + '"'),$direction,'phased',('"' + $fixture + '"')) $Root
    } catch {
        $failures += "$direction : $_"
        Write-Warning "$direction : $_"
    } finally {
        if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Recurse -Force }
    }
}
if ($failures.Count -gt 0) { throw ($failures -join '; ') }
