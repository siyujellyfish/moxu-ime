# Local, fixture-only regression suite. Never register a TIP or install artifacts.
param(
    [ValidateSet('host','service','ui','learning')]
    [string[]] $Zones = @('host','service','ui','learning'),
    [switch] $SkipUnit
)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') {
    throw 'This CI regression requires Windows x64'
}
function Invoke-Cargo([string[]] $CargoArgs) {
    & cargo @CargoArgs
    if ($LASTEXITCODE -ne 0) { throw "Cargo validation failed: $($CargoArgs -join ' ')" }
}
function Invoke-Fixture([string] $Exe, [string[]] $FixtureArgs, [int] $DeadlineMs) {
    $exePath = (Resolve-Path -LiteralPath $Exe).Path
    $options = @{ FilePath = $exePath; NoNewWindow = $true; PassThru = $true }
    if ($FixtureArgs.Count -gt 0) { $options.ArgumentList = $FixtureArgs }
    $process = Start-Process @options
    try {
        if (!$process.WaitForExit($DeadlineMs)) {
            & taskkill /PID $process.Id /T /F | Out-Host
            throw "Fixture exceeded deadline: $Exe"
        }
        if ($process.ExitCode -ne 0) { throw "Fixture failed: $Exe ($($process.ExitCode))" }
    } finally {
        if (!$process.HasExited) { & taskkill /PID $process.Id /T /F | Out-Host }
        $process.Dispose()
    }
}
Push-Location (Join-Path $PSScriptRoot '../..')
try {
    if ('host' -in $Zones -or 'service' -in $Zones) {
        # Selective runs may not have performed the full workspace release build.
        if ($SkipUnit) { Invoke-Cargo @('build','-p','moxu-tsf','--release','--locked') }
        Invoke-Cargo @('build','-p','moxu-tsf','--examples','--release','--locked')
    }
    if ('host' -in $Zones) {
        $dll = (Resolve-Path -LiteralPath 'target/release/moxu_tsf.dll').Path
        Invoke-Fixture 'target/release/examples/tsf_dll_smoke.exe' @(('"' + $dll + '"')) 30000
        Invoke-Fixture 'target/release/examples/tsf_composition_smoke.exe' @() 30000
    }
    if (!$SkipUnit) {
        foreach ($name in @('settings','learning','ipc','native-ui')) {
            $zone = switch ($name) {
                'settings' { 'ui' }
                'native-ui' { 'ui' }
                'learning' { 'learning' }
                'ipc' { 'service' }
            }
            if ($zone -notin $Zones) { continue }
            $manifest = "spikes/$name/Cargo.toml"
            Invoke-Cargo @('fmt','--manifest-path',$manifest,'--','--check')
            Invoke-Cargo @('clippy','--manifest-path',$manifest,'--all-targets','--locked','--','-D','warnings')
            Invoke-Cargo @('test','--manifest-path',$manifest,'--locked')
        }
    }
    if ('host' -in $Zones -or 'service' -in $Zones) {
        Invoke-Cargo @('build','--manifest-path','spikes/ipc/Cargo.toml','--release','--locked')
        if ('service' -in $Zones) {
            Invoke-Fixture 'spikes/ipc/target/release/moxu-ipc-spike.exe' @('server') 60000
        }
        $hostFixture = (Resolve-Path -LiteralPath 'target/release/examples/tsf_composition_smoke.exe').Path
        # Replace (do not duplicate) the previous host bridge invocation.
        # The same authenticated TSF fixture now consumes its reservation in SQLite.
        Invoke-Cargo @('build','--manifest-path','spikes/learning/Cargo.toml','--example','host_bridge','--release','--locked')
        Invoke-Fixture 'spikes/learning/target/release/examples/host_bridge.exe' @(('"' + $hostFixture + '"')) 60000
    }
    Write-Output 'Windows local subsystem regression: PASS'
} finally {
    Pop-Location
}
