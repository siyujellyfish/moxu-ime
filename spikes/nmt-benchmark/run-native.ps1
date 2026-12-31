param([Parameter(Mandatory)][string]$Root)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') { throw 'Windows x64 CI required' }
$src = Join-Path $Root 'native-src'
$models = Join-Path $Root 'mozilla-models'
$commit = '70944256e6d425467e1bb56cd4f06059c0bb4aa5'
function Checked([string]$Exe, [string[]]$Arguments) {
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Exe failed: $LASTEXITCODE" }
}
& (Join-Path $PSScriptRoot 'stage-mozilla.ps1') $models
Checked git @('init',$src)
Checked git @('-C',$src,'remote','add','origin','https://github.com/Freeesia/BergamotTranslatorSharp.git')
Checked git @('-C',$src,'fetch','--depth','1','origin',$commit)
Checked git @('-C',$src,'checkout','--detach','FETCH_HEAD')
if ((& git -C $src rev-parse HEAD) -cne $commit) { throw 'native source mismatch' }
Checked git @('-C',$src,'submodule','update','--init','--recursive')
Checked git @('-C',$src,'submodule','status','--recursive')
if ((& git -C (Join-Path $src 'bergamot-translator') rev-parse HEAD) -cne '9271618ebbdc5d21ac4dc4df9e72beb7ce644774') { throw 'Bergamot source mismatch' }
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'native-benchmark.cpp') -Destination (Join-Path $src 'native-sample/bergamot.cpp') -Force
$toolchain = 'C:/vcpkg/scripts/buildsystems/vcpkg.cmake'
if (!(Test-Path $toolchain)) { throw 'Expected runner vcpkg toolchain unavailable' }
$b = Join-Path $src 'build'
Checked cmake @('-S',$src,'-B',$b,'-A','x64','-DBUILD_ARCH=corei7-avx','-DCMAKE_BUILD_TYPE=Release','-DUSE_STATIC_LIBS=ON','-DCMAKE_POLICY_VERSION_MINIMUM=3.5','-DVCPKG_TARGET_TRIPLET=x64-windows-static',"-DCMAKE_TOOLCHAIN_FILE=$toolchain",'-DGIT_SUBMODULE=OFF')
Checked cmake @('--build',$b,'--config','Release','-j3','--target','native-sample')
$exe = (Resolve-Path (Join-Path $b 'native-sample/Release/native-sample.exe')).Path
$fixture = (Resolve-Path (Join-Path $PSScriptRoot 'corpus.tsv')).Path
"CORPUS_SHA256 $((Get-FileHash -LiteralPath $fixture).Hash.ToLowerInvariant())"
Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors | Format-List
Get-CimInstance Win32_OperatingSystem | Select-Object Caption,Version,TotalVisibleMemorySize | Format-List
Get-ChildItem (Split-Path $exe) -File | Where-Object Extension -in '.dll','.exe' | ForEach-Object { "RUNTIME_FILE $($_.Name) $($_.Length) $((Get-FileHash -LiteralPath $_.FullName).Hash.ToLowerInvariant())" }
$env:OMP_NUM_THREADS = '2'
$env:MKL_NUM_THREADS = '2'
foreach ($direction in @('zh-Hant-en','en-zh-Hant')) {
    $config = Join-Path (Join-Path $models $direction) 'config.yml'
    $stdout = Join-Path $Root "$direction.stdout"
    $stderr = Join-Path $Root "$direction.stderr"
    $p = Start-Process -FilePath $exe -ArgumentList @(('"' + $config + '"'),('"' + $fixture + '"'),$direction) -PassThru -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    $ws = 0L; $private = 0L
    $clock = [Diagnostics.Stopwatch]::StartNew()
    try {
        while (!$p.HasExited) {
            try {
                $p.Refresh()
                $ws = [Math]::Max($ws,$p.PeakWorkingSet64)
                $private = [Math]::Max($private,$p.PrivateMemorySize64)
            } catch { if (!$p.HasExited) { throw } }
            if ($clock.Elapsed.TotalSeconds -gt 180) { throw 'Native benchmark timeout' }
            Start-Sleep -Milliseconds 20
        }
        $p.WaitForExit()
        Get-Content -LiteralPath $stdout -Encoding UTF8
        Get-Content -LiteralPath $stderr -Encoding UTF8
        "BERGAMOT_RESULT $direction exit=$($p.ExitCode) peak_ws_bytes=$ws sampled_private_bytes=$private"
        if ($p.ExitCode -ne 0) { throw "Native benchmark failed $direction" }
    } finally {
        if (!$p.HasExited) { $p.Kill(); $p.WaitForExit() }
        $p.Dispose()
    }
}
