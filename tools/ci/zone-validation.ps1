# Scoped prevalidation; no changes to required PR or main integration gates.
param(
    [switch] $Full,
    [switch] $Core,
    [switch] $Resources,
    [switch] $Learning,
    [switch] $HostZone,
    [switch] $Service,
    [switch] $UI,
    [switch] $Translation
)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') {
    throw 'Windows x64 required'
}
function Invoke-Cargo([string[]] $CargoArgs) {
    & cargo @CargoArgs
    if ($LASTEXITCODE -ne 0) { throw "Cargo validation failed: $($CargoArgs -join ' ')" }
}
function Test-Package([string] $Name) {
    Write-Output "Scoped workspace package: $Name"
    Invoke-Cargo @('fmt','-p',$Name,'--','--check')
    Invoke-Cargo @('clippy','-p',$Name,'--all-targets','--locked','--','-D','warnings')
    Invoke-Cargo @('test','-p',$Name,'--locked')
}
function Test-Standalone([string] $Name) {
    $manifest = "spikes/$Name/Cargo.toml"
    Write-Output "Scoped standalone package: $Name"
    Invoke-Cargo @('fmt','--manifest-path',$manifest,'--','--check')
    Invoke-Cargo @('clippy','--manifest-path',$manifest,'--all-targets','--locked','--','-D','warnings')
    Invoke-Cargo @('test','--manifest-path',$manifest,'--locked')
}
if (!$Full) {
    if ($Core) { Test-Package 'moxu-core' }
    if ($Resources) { Test-Package 'moxu-resources' }
    if ($HostZone) { Test-Package 'moxu-tsf' }
    if ($UI) { Test-Package 'moxu-ui-spike' }
}
if ($Learning) { Test-Standalone 'learning' }
if ($Service) { Test-Standalone 'ipc' }
if ($UI) { Test-Standalone 'settings' }
if ($HostZone -or $Service) {
    $zones = @()
    if ($HostZone) { $zones += 'host' }
    if ($Service) { $zones += 'service' }
    & ./tools/ci/windows-regression.ps1 -Zones $zones -SkipUnit
}
if ($Translation) {
    # Existing prototypes only; no external runtime/model download or inference.
    # The explicit 1.88 toolchain is already required by the Marian spike.
    & rustup toolchain install 1.88.0 --profile minimal --component rustfmt --component clippy
    if ($LASTEXITCODE -ne 0) { throw 'Marian toolchain installation failed' }
    foreach ($name in @('nmt','marian')) {
        $toolchain = if ($name -eq 'marian') { '+1.88.0' } else { '+1.85.1' }
        $manifest = "spikes/$name/Cargo.toml"
        Invoke-Cargo @($toolchain,'fmt','--manifest-path',$manifest,'--','--check')
        Invoke-Cargo @($toolchain,'check','--manifest-path',$manifest,'--all-targets','--locked')
    }
    Write-Output 'Translation source checks only: no model inference'
}
Write-Output 'Selected Windows zones: PASS'
