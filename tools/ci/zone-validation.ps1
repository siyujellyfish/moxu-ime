# Scoped prevalidation; no changes to required PR or main integration gates.
param(
    [switch] $Full,
    [switch] $Core,
    [switch] $Resources,
    [switch] $Learning,
    [switch] $HostZone,
    [switch] $Service,
    [switch] $UI,
    [switch] $Translation,
    [switch] $FormatOnly
)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') {
    throw 'Windows x64 required'
}
function Invoke-Cargo([string[]] $CargoArgs) {
    & cargo @CargoArgs
    if ($LASTEXITCODE -ne 0) { throw "Cargo validation failed: $($CargoArgs -join ' ')" }
}
# Run every selected formatter check before expensive compilation or fixtures.
# On a mismatch normalize only for diagnostics, then fail (never test modified
# sources or mark the commit green). The workflow prints exact changed files.
if ($FormatOnly) {
    $failed = $false
    function Test-Format([string[]] $CargoArgs) {
        & cargo @CargoArgs -- --check
        if ($LASTEXITCODE -eq 0) { return }
        $script:failed = $true
        & cargo @CargoArgs
        if ($LASTEXITCODE -ne 0) {
            Write-Warning "Unable to produce canonical formatting: $($CargoArgs -join ' ')"
        }
    }
    if ($Full) {
        Test-Format @('fmt','--all')
    } else {
        if ($Core) { Test-Format @('fmt','-p','moxu-core') }
        if ($Resources) { Test-Format @('fmt','-p','moxu-resources') }
        if ($HostZone) { Test-Format @('fmt','-p','moxu-tsf') }
        if ($UI) { Test-Format @('fmt','-p','moxu-ui-spike') }
    }
    if ($Learning) { Test-Format @('fmt','--manifest-path','spikes/learning/Cargo.toml') }
    if ($Service) { Test-Format @('fmt','--manifest-path','spikes/ipc/Cargo.toml') }
    if ($UI) { Test-Format @('fmt','--manifest-path','spikes/settings/Cargo.toml') }
    if ($Translation) {
        & rustup toolchain install 1.88.0 --profile minimal --component rustfmt
        if ($LASTEXITCODE -ne 0) { throw 'Marian toolchain installation failed' }
        Test-Format @('+1.85.1','fmt','--manifest-path','spikes/nmt/Cargo.toml')
        Test-Format @('+1.88.0','fmt','--manifest-path','spikes/marian/Cargo.toml')
    }
    if ($failed) { throw 'Selected formatting check failed; see canonical file output' }
    Write-Output 'All selected format checks: PASS'
    return
}

function Test-Package([string] $Name) {
    Write-Output "Scoped workspace package: $Name"
    Invoke-Cargo @('clippy','-p',$Name,'--all-targets','--locked','--','-D','warnings')
    Invoke-Cargo @('test','-p',$Name,'--locked')
}
function Test-Standalone([string] $Name) {
    $manifest = "spikes/$Name/Cargo.toml"
    Write-Output "Scoped standalone package: $Name"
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
    foreach ($name in @('nmt','marian')) {
        $toolchain = if ($name -eq 'marian') { '+1.88.0' } else { '+1.85.1' }
        $manifest = "spikes/$name/Cargo.toml"
        Invoke-Cargo @($toolchain,'check','--manifest-path',$manifest,'--all-targets','--locked')
    }
    Write-Output 'Translation source checks only: no model inference'
}
Write-Output 'Selected Windows zones: PASS'
