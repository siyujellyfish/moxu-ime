# Research-only inventory; never copies vendor binaries or license contents to Git.
param(
    [Parameter(Mandatory)][string]$BuildRoot,
    [Parameter(Mandatory)][string]$RuntimeDirectory
)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') { throw 'Windows x64 CI required' }
$build = (Resolve-Path -LiteralPath $BuildRoot).Path
$runtime = (Resolve-Path -LiteralPath $RuntimeDirectory).Path
$installed = Join-Path $build 'vcpkg_installed'
$triplet = Join-Path $installed 'x64-windows-static'
$status = Join-Path $installed 'vcpkg/status'
if (!(Test-Path -LiteralPath $status) -or !(Test-Path -LiteralPath $triplet)) { throw 'Missing actual vcpkg installation metadata' }
# Read installed status rather than infer from the manifest; only relevant fields.
$blocks = [regex]::Split([IO.File]::ReadAllText($status), '\r?\n\r?\n')
$packages = @()
foreach ($block in $blocks) {
    $fields = @{}
    foreach ($line in ($block -split '\r?\n')) {
        if ($line -cmatch '^([A-Za-z-]+): (.*)$') { $fields[$Matches[1]] = $Matches[2] }
    }
    if ($fields['Status'] -eq 'install ok installed' -and $fields['Architecture'] -eq 'x64-windows-static' -and !$fields.ContainsKey('Feature')) {
        if (!$fields['Package'] -or !$fields['Version']) { throw 'Incomplete installed package identity' }
        $packages += $fields['Package']
        "AUDIT_PACKAGE $($fields['Package']) $($fields['Version']) port=$($fields['Port-Version']) abi=$($fields['Abi'])"
    }
}
if ($packages -notcontains 'intel-mkl' -or $packages -notcontains 'pcre2') { throw 'Missing expected native dependencies' }
foreach ($pkg in ($packages | Sort-Object -Unique)) {
    $share = Join-Path (Join-Path $triplet 'share') $pkg
    if (!(Test-Path -LiteralPath $share)) { throw "Missing package share: $pkg" }
    $notices = @(Get-ChildItem -LiteralPath $share -Recurse -File | Where-Object {
        $_.Name -match '^(copyright|license|licence|notice|third-party|redist)' -or $_.FullName -match '[\\/]licensing[\\/]'
    })
    if ($notices.Count -eq 0) { throw "No license evidence: $pkg" }
    foreach ($f in $notices) {
        $rel = [IO.Path]::GetRelativePath($triplet,$f.FullName)
        "AUDIT_NOTICE $pkg $rel $($f.Length) $((Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant())"
    }
}
foreach ($name in @('mkl_intel_ilp64.lib','mkl_sequential.lib','mkl_core.lib')) {
    $file = Join-Path (Join-Path $triplet 'lib') $name
    if (!(Test-Path -LiteralPath $file)) { throw "Expected MKL link input missing: $name" }
    "AUDIT_LINK_INPUT $name $((Get-Item -LiteralPath $file).Length) $((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant())"
}
# Inspect the actual MSBuild link command for the wrapper DLL, not every cloned
# submodule or all available .lib files. Tlogs normally use UTF-16 BOM.
$linkLogs = @(Get-ChildItem -LiteralPath (Join-Path $build 'bergamot-translator-dynamic') -Recurse -File -Filter 'link.command.1.tlog')
if ($linkLogs.Count -eq 0) { throw 'No native wrapper linker command evidence' }
$linkEvidence = @()
foreach ($f in $linkLogs) {
    $content = [IO.File]::ReadAllText($f.FullName)
    if ($content -notmatch '(?i)bergamot\.dll') { continue }
    "AUDIT_LINK_TLOG $([IO.Path]::GetRelativePath($build,$f.FullName)) $((Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant())"
    # Only library names; do not log arbitrary build environment paths.
    $libraries = @([regex]::Matches($content,'(?i)([A-Za-z0-9_.+-]+\.lib)\b') | ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique)
    $linkEvidence += $libraries
    foreach ($name in $libraries) { "AUDIT_LINK_LIBRARY $name" }
}
if ($linkEvidence.Count -eq 0) { throw 'No DLL linker library evidence' }
foreach ($name in @('mkl_intel_ilp64.lib','mkl_sequential.lib','mkl_core.lib')) {
    if ($linkEvidence -notcontains $name) { throw "MKL link input not observed in DLL linker command: $name" }
}
# Use PE dependency listing on our produced wrapper/fixture, not reverse-engineering vendor code.
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
if (!(Test-Path -LiteralPath $vswhere)) { throw 'Visual Studio discovery unavailable' }
$vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -ne 0 -or !$vs) { throw 'Visual Studio installation unavailable' }
$vc = Get-ChildItem -LiteralPath (Join-Path $vs 'VC/Tools/MSVC') -Directory | Sort-Object Name -Descending | Select-Object -First 1
$dumpbin = Join-Path $vc.FullName 'bin/Hostx64/x64/dumpbin.exe'
if (!(Test-Path -LiteralPath $dumpbin)) { throw 'dumpbin unavailable' }
foreach ($name in @('bergamot.dll','native-sample.exe')) {
    $file = Join-Path $runtime $name
    if (!(Test-Path -LiteralPath $file)) { throw "Missing runtime file $name" }
    "AUDIT_RUNTIME $name $((Get-Item -LiteralPath $file).Length) $((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant())"
    & $dumpbin /DEPENDENTS $file
    if ($LASTEXITCODE -ne 0) { throw "Dependency inspection failed: $name" }
}
'AUDIT_INVENTORY_COMPLETE (metadata only; legal and transitive review still required)'
