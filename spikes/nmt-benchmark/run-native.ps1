param([Parameter(Mandatory)][string]$Root, [switch]$TuneAllocator)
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
if ($TuneAllocator) {
    # Research-only patch against the exact Marian gitlink. 128 MiB default
    # rounds all smaller YAML workspace values to 128 MiB and grows cache similarly.
    $marian = Join-Path $src 'bergamot-translator/3rd_party/marian-dev'
    if ((& git -C $marian rev-parse HEAD) -cne '2781d735d4a10dca876d61be587afdab2726293c') { throw 'Marian pin mismatch' }
    $header = Join-Path $marian 'src/tensors/tensor_allocator.h'
    $text = [IO.File]::ReadAllText($header)
    $old = 'const size_t CHUNK = 128;'
    if ([regex]::Matches($text,[regex]::Escape($old)).Count -ne 1) { throw 'Allocator patch anchor mismatch' }
    [IO.File]::WriteAllText($header,$text.Replace($old,'const size_t CHUNK = 16;'),[Text.UTF8Encoding]::new($false))
    Checked git @('-C',$marian,'diff','--','src/tensors/tensor_allocator.h')
    "ALLOCATOR_CHUNK_MIB 16 $((Get-FileHash -LiteralPath $header).Hash.ToLowerInvariant())"
    # Selected development profile from the paired run 52981544286.
    & (Join-Path $PSScriptRoot '../../tools/nmt-research/apply-scorer-move.ps1') -MarianRoot $marian
    # Selected one-shot inference staging release from 52988672648.
    & (Join-Path $PSScriptRoot '../../tools/nmt-research/apply-scorer-release.ps1') -MarianRoot $marian
    "NMT_PROFILE W16-SCORER-MOVE-RELEASE"
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'native-benchmark.cpp') -Destination (Join-Path $src 'native-sample/bergamot.cpp') -Force
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'native-worker.h') -Destination (Join-Path $src 'native-sample/native-worker.h') -Force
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
if ($TuneAllocator) {
    # Reuse exact source pipelines; stage once for both directions. A changed
    # weekly archive is a real blocker, never use a substitute or fixture
    # under the pinned label. Still execute independent native fixtures.
    $residentRoot = Join-Path $Root 'resident-pinned'
    $residentReady = $false
    $priorContext = $env:CONTEXT_SOURCE
    try {
        New-Item -ItemType Directory -Path $residentRoot | Out-Null
        $env:CONTEXT_SOURCE = 'true'
        & (Join-Path $PSScriptRoot '../../tools/ci/inspect-naer.ps1') -ExportRoot $residentRoot
        & (Join-Path $PSScriptRoot '../../tools/ci/inspect-symbols.ps1') -ExportRoot $residentRoot
        $residentReady = $true
        'NATIVE_PINNED_RESIDENT_STAGE_PASS'
    } catch {
        $failures += "Pinned resident resource staging : $_"
        Write-Warning "Pinned resident resource staging : $_"
    } finally {
        $env:CONTEXT_SOURCE = $priorContext
    }
    $ref = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'evidence/52956538976.json') -Raw | ConvertFrom-Json
    $h1 = (Resolve-Path (Join-Path $PSScriptRoot '../../docs/phase3/nmt-holdout-h1.tsv')).Path
    "HOLDOUT_SHA256 $((Get-FileHash -LiteralPath $h1).Hash.ToLowerInvariant())"
    $lines = @(Get-Content -LiteralPath $h1 -Encoding UTF8)
    if ($lines.Count -ne 51) { throw 'H1 requires 50 rows plus header' }
    $pairs = @()
    for ($i=1; $i -lt $lines.Count; $i++) {
        $cols = $lines[$i].Split([char]9)
        if ($cols.Count -ne 5 -or $cols[0] -cne ('H{0:D3}' -f $i)) { throw 'Invalid H1 identity' }
        $pairs += ($cols[2] + [char]9 + $cols[3])
    }
    $holdout = Join-Path $Root 'holdout.tsv'
    [IO.File]::WriteAllLines($holdout,[string[]]$pairs,[Text.UTF8Encoding]::new($false))
    # Hash actual projected two-column input, as well as the frozen annotated source.
    "HOLDOUT_PROJECTED_SHA256 $((Get-FileHash -LiteralPath $holdout).Hash.ToLowerInvariant())"
    foreach ($workspace in @(16)) {
        foreach ($direction in @('zh-Hant-en','en-zh-Hant')) {
            $engine = "BERGAMOT-W$workspace"
            try {
                $dir = Join-Path $models $direction
                $baseConfig = [IO.File]::ReadAllText((Join-Path $dir 'config.yml'))
                if ([regex]::Matches($baseConfig,'(?m)^workspace: 128\r?$').Count -ne 1) { throw 'Workspace config anchor mismatch' }
                $config = Join-Path $dir "workspace-$workspace.yml"
                [IO.File]::WriteAllText($config,([regex]::Replace($baseConfig,'(?m)^workspace: 128\r?$',"workspace: $workspace")),[Text.UTF8Encoding]::new($false))
                Measure-Worker $engine $direction $exe @(('"' + $config + '"'),('"' + $fixture + '"'),$direction) $Root
                $prior = @($ref.results | Where-Object { $_.engine -eq 'BERGAMOT' -and $_.direction -eq $direction })
                if ($prior.Count -ne 1 -or $prior[0].outputs.Count -ne 20) { throw 'Missing reference outputs' }
                $actual = @(Get-Content -LiteralPath (Join-Path $Root "$engine-$direction.stdout") -Encoding UTF8 | Where-Object { $_ -cmatch '^OUTPUT\t' })
                if ($actual.Count -ne 20) { throw 'Incomplete parity results' }
                $mismatch = 0
                for ($i=0; $i -lt 20; $i++) {
                    $fields = $actual[$i].Split([char]9)
                    if ($fields.Count -ne 4 -or [int]$fields[1] -ne $i) { throw 'Output identity mismatch' }
                    if ($fields[3] -cne $prior[0].outputs[$i].text) {
                        $mismatch++
                        "PARITY_DIFF $engine $direction id=$i expected=$($prior[0].outputs[$i].text) actual=$($fields[3])"
                    }
                }
                "PARITY_RESULT $engine $direction matches=$($actual.Count-$mismatch)/20 reference_run=52956538976"
                # Holdout is diagnostic; do not hide a divergence or skip holdout because of one.
                Measure-Worker "$engine-H1" $direction $exe @(('"' + $config + '"'),('"' + $holdout + '"'),$direction) $Root
                $env:MOXU_NATIVE_EXE = $exe
                # Research-only same-build identities, NOT independent release approval.
                $env:MOXU_NATIVE_MODELS = $models
                $dll = Join-Path (Split-Path $exe) 'bergamot.dll'
                $env:MOXU_NATIVE_EXE_BYTES = [string](Get-Item -LiteralPath $exe).Length
                $env:MOXU_NATIVE_DLL_BYTES = [string](Get-Item -LiteralPath $dll).Length
                $env:MOXU_NATIVE_EXE_SHA256 = (Get-FileHash -LiteralPath $exe).Hash.ToLowerInvariant()
                $env:MOXU_NATIVE_DLL_SHA256 = (Get-FileHash -LiteralPath $dll).Hash.ToLowerInvariant()
                $env:MOXU_NATIVE_DIRECTION = $direction
                $env:MOXU_NATIVE_REFERENCE = Join-Path $Root "$engine-$direction.stdout"
                try {
                    if (Test-Path Env:MOXU_NATIVE_APPCONTAINER_SID) { throw 'Unexpected native isolation setting' }
                    Checked cargo @('test','--manifest-path','spikes/ipc/Cargo.toml','--locked','--test','nmt_native','--','--ignored','--nocapture')
                    $nativeArgs = @{ Root = $Root }
                    if ($residentReady) { $nativeArgs.ResidentRoot = $residentRoot }
                    & (Join-Path $PSScriptRoot '../../tools/nmt-research/run-native-appcontainer.ps1') @nativeArgs
                } finally {
                    foreach ($key in @('MOXU_NATIVE_EXE','MOXU_NATIVE_MODELS','MOXU_NATIVE_EXE_BYTES','MOXU_NATIVE_DLL_BYTES','MOXU_NATIVE_EXE_SHA256','MOXU_NATIVE_DLL_SHA256','MOXU_NATIVE_DIRECTION','MOXU_NATIVE_REFERENCE')) {
                        Remove-Item "Env:$key" -ErrorAction SilentlyContinue
                    }
                }
                if ($mismatch -ne 0) { throw 'Cross-run output difference requires review' }
            } catch {
                $failures += "$engine $direction : $_"
                Write-Warning "$engine $direction : $_"
            }
        }
    }
} else {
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
}
try {
    & (Join-Path $PSScriptRoot '../../tools/nmt-research/audit-native.ps1') -BuildRoot $b -RuntimeDirectory (Split-Path $exe)
} catch {
    $failures += "Native inventory : $_"
    Write-Warning "Native inventory : $_"
}
if ($failures.Count -gt 0) { throw ($failures -join '; ') }
