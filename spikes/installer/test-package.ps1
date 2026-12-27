param(
    [Parameter(Mandatory=$true)][string]$Compiler,
    [Parameter(Mandatory=$true)][string]$Dll
)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$payload = Join-Path $here 'payload'
$out = Join-Path $here 'out'
New-Item -ItemType Directory -Force $payload,$out | Out-Null
Copy-Item -LiteralPath $Dll -Destination (Join-Path $payload 'moxu_tsf.dll')
$expectedHash = (Get-FileHash $Dll -Algorithm SHA256).Hash
$reg = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\MoXu-Phase2-Installer-Spike-49BE66C8_is1'
$default = Join-Path $env:LOCALAPPDATA 'Programs\MoXu-Phase2-Spike'
$custom = Join-Path $env:RUNNER_TEMP 'MoXu 包裝 spike custom'
if ((Test-Path $default) -or (Test-Path $custom) -or (Test-Path $reg)) { throw 'test destination already exists; refusing overwrite' }
function Run-Checked([string]$Exe, [string[]]$Arguments) {
    $proc = Start-Process -FilePath $Exe -ArgumentList $Arguments -PassThru -Wait
    if ($proc.ExitCode -ne 0) { throw "process returned $($proc.ExitCode): $Exe" }
}
function Verify-Install([string]$Dir,[string]$Version,[string]$UserData) {
    if ((Get-FileHash (Join-Path $Dir 'moxu_tsf.dll') -Algorithm SHA256).Hash -ne $expectedHash) { throw 'payload hash mismatch' }
    if ((Get-Content (Join-Path $Dir 'version.txt') -Raw).Trim() -ne $Version) { throw 'version mismatch' }
    if ((Get-Content (Join-Path $Dir 'release-marker.txt') -Raw).Trim() -ne "marker-$Version") { throw 'rollback marker mismatch' }
    if ((Get-Content (Join-Path $Dir 'data\settings.toml') -Raw).Trim() -ne $UserData) { throw 'user settings mismatch' }
    if (!(Test-Path $reg)) { throw 'HKCU uninstall metadata missing' }
    $meta = Get-ItemProperty $reg
    if ($meta.DisplayVersion -ne $Version) { throw 'uninstall version metadata mismatch' }
    $registered = [IO.Path]::GetFullPath($meta.InstallLocation).TrimEnd('\')
    if ($registered -ne [IO.Path]::GetFullPath($Dir).TrimEnd('\')) { throw 'HKCU install location mismatch' }
}
function Uninstall-Checked([string]$Dir,[string]$UserData) {
    $exe = Join-Path $Dir 'unins000.exe'
    Run-Checked $exe @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART')
    if ((Test-Path (Join-Path $Dir 'moxu_tsf.dll')) -or (Test-Path (Join-Path $Dir 'version.txt')) -or (Test-Path (Join-Path $Dir 'release-marker.txt')) -or (Test-Path $reg)) { throw 'uninstall left product files or metadata' }
    if ((Get-Content (Join-Path $Dir 'data\settings.toml') -Raw).Trim() -ne $UserData) { throw 'user settings were lost' }
}
foreach ($version in @('0.0.1','0.0.2')) {
    Set-Content -LiteralPath (Join-Path $payload 'version.txt') -Value $version -Encoding ascii
    Set-Content -LiteralPath (Join-Path $payload 'release-marker.txt') -Value "marker-$version" -Encoding ascii
    Set-Content -LiteralPath (Join-Path $payload 'default.toml') -Value ('fixture_version = "'+$version+'"') -Encoding ascii
    & $Compiler "/DSpikeVersion=$version" (Join-Path $here 'moxu-spike.iss')
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed: $LASTEXITCODE" }
    $exe = Join-Path $out "moxu-spike-$version.exe"
    "PACKAGE $version size=$((Get-Item $exe).Length) sha256=$((Get-FileHash $exe -Algorithm SHA256).Hash)"
}
$v1 = Join-Path $out 'moxu-spike-0.0.1.exe'
$v2 = Join-Path $out 'moxu-spike-0.0.2.exe'
$flags = @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/SP-')
Run-Checked $v1 $flags
Verify-Install $default '0.0.1' 'fixture_version = "0.0.1"'
Uninstall-Checked $default 'fixture_version = "0.0.1"'
"Default per-user install/uninstall with retained settings: PASS"
Run-Checked $v1 ($flags + @('/DIR="' + $custom + '"'))
Verify-Install $custom '0.0.1' 'fixture_version = "0.0.1"'
$edited = 'custom_user_value = "keep"'
Set-Content -LiteralPath (Join-Path $custom 'data\settings.toml') -Value $edited -Encoding ascii
# Deny replace/delete of the existing version marker after the preceding marker
# is eligible for update. No production file or registry key is involved.
$locked = [IO.File]::Open((Join-Path $custom 'version.txt'),[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
try {
    $failureLog = Join-Path $env:RUNNER_TEMP 'moxu-locked-update.log'
    $failed = Start-Process -FilePath $v2 -ArgumentList ($flags + @('/LOG="' + $failureLog + '"')) -PassThru
    if (!$failed.WaitForExit(60000)) {
        taskkill /PID $failed.Id /T /F
        throw 'blocked upgrade exceeded watchdog'
    }
    "Injected locked-file upgrade exit=$($failed.ExitCode)"
    if ($failed.ExitCode -eq 0) { throw 'blocked upgrade reported success' }
} finally {
    $locked.Dispose()
}
Verify-Install $custom '0.0.1' $edited
"Locked-file update rejection preserves prior version, marker and settings: PASS"
Run-Checked $v2 $flags
Verify-Install $custom '0.0.2' $edited
Uninstall-Checked $custom $edited
"Custom Unicode/space path, in-place update, retained settings, uninstall: PASS"
