# Local, fixture-only regression suite. Never register a TIP or install artifacts.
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
    # Workspace release build must already have produced the actual COM DLL.
    Invoke-Cargo @('build','-p','moxu-tsf','--examples','--release','--locked')
    $dll = (Resolve-Path -LiteralPath 'target/release/moxu_tsf.dll').Path
    Invoke-Fixture 'target/release/examples/tsf_dll_smoke.exe' @(('"' + $dll + '"')) 30000
    Invoke-Fixture 'target/release/examples/tsf_composition_smoke.exe' @() 30000
    foreach ($name in @('settings','learning','ipc','native-ui')) {
        $manifest = "spikes/$name/Cargo.toml"
        Invoke-Cargo @('fmt','--manifest-path',$manifest,'--','--check')
        Invoke-Cargo @('clippy','--manifest-path',$manifest,'--all-targets','--locked','--','-D','warnings')
        Invoke-Cargo @('test','--manifest-path',$manifest,'--locked')
    }
    Invoke-Cargo @('build','--manifest-path','spikes/ipc/Cargo.toml','--release','--locked')
    Invoke-Fixture 'spikes/ipc/target/release/moxu-ipc-spike.exe' @('server') 60000
    $hostFixture = (Resolve-Path -LiteralPath 'target/release/examples/tsf_composition_smoke.exe').Path
    Invoke-Fixture 'spikes/ipc/target/release/moxu-ipc-spike.exe' @('server-bridge', ('"' + $hostFixture + '"')) 60000
    Write-Output 'Windows local subsystem regression: PASS'
} finally {
    Pop-Location
}
