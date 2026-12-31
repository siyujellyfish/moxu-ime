param([Parameter(Mandatory)][string]$Root)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') { throw 'Windows x64 CI required' }
$src = Join-Path $Root 's'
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
# Git command-scoped settings propagate through nested submodule processes.
# Short paths also reduce risk in CMake/MSVC beyond Git's long-path support.
Checked git @('-C',$src,'config','core.longpaths','true')
Checked git @('-c','core.longpaths=true','-C',$src,'submodule','update','--init','--recursive')
$submodules = & git -c core.longpaths=true -C $src submodule status --recursive
if ($LASTEXITCODE -ne 0 -or @($submodules | Where-Object { $_ -notmatch '^ [0-9a-f]{40} ' }).Count -ne 0) { throw 'Submodule checkout not exact' }
Checked git @('-C',$src,'submodule','status','--recursive')
if ((& git -C (Join-Path $src 'bergamot-translator') rev-parse HEAD) -cne '9271618ebbdc5d21ac4dc4df9e72beb7ce644774') { throw 'Bergamot source mismatch' }
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'native-benchmark.cpp') -Destination (Join-Path $src 'native-sample/bergamot.cpp') -Force
$toolchain = 'C:/vcpkg/scripts/buildsystems/vcpkg.cmake'
if (!(Test-Path $toolchain)) { throw 'Expected runner vcpkg toolchain unavailable' }
$b = Join-Path $src 'b'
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
. (Join-Path $PSScriptRoot 'measure.ps1')
$failures = @()
foreach ($direction in @('zh-Hant-en','en-zh-Hant')) {
    try {
        $dir = Join-Path $models $direction
        Measure-Assets 'BERGAMOT' $direction $dir $Root
        $config = Join-Path $dir 'config.yml'
        Measure-Worker 'BERGAMOT' $direction $exe @(('"' + $config + '"'),('"' + $fixture + '"'),$direction) $Root
    } catch {
        $failures += "$direction : $_"
        Write-Warning "$direction : $_"
    }
}
if ($failures.Count -gt 0) { throw ($failures -join '; ') }
