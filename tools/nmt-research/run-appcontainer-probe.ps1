# Explicit Windows x64 CI-only probe; no firewall or loopback exemptions.
# Creates one disposable profile, grants only RX on a private fixture copy,
# tests a parent-owned loopback socket, deletes the profile and directory.
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64' -or $env:CI -ne 'true') {
    throw 'Disposable Windows x64 CI runner required'
}
. (Join-Path $PSScriptRoot 'appcontainer-wfp-evidence.ps1')
Test-MoxuWfpParser
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Security.Principal;
public static class MoxuProbeProfile {
    [DllImport("userenv.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    private static extern int CreateAppContainerProfile(string name, string display, string description, IntPtr caps, uint count, out IntPtr sid);
    [DllImport("userenv.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    private static extern int DeleteAppContainerProfile(string name);
    [DllImport("userenv.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    private static extern int GetAppContainerFolderPath(string sid, out IntPtr path);
    public static string Folder(string sid) {
        IntPtr path;
        int hr = GetAppContainerFolderPath(sid, out path);
        if (hr != 0) Marshal.ThrowExceptionForHR(hr < 0 ? hr : unchecked((int)0x80004005));
        try { return Marshal.PtrToStringUni(path); }
        finally { Marshal.FreeCoTaskMem(path); }
    }
    [DllImport("advapi32.dll")]
    private static extern IntPtr FreeSid(IntPtr sid);
    public static string Create(string name) {
        IntPtr sid;
        int hr = CreateAppContainerProfile(name, name, name, IntPtr.Zero, 0, out sid);
        if (hr != 0) Marshal.ThrowExceptionForHR(hr < 0 ? hr : unchecked((int)0x80004005));
        try { return new SecurityIdentifier(sid).Value; }
        finally { FreeSid(sid); }
    }
    public static void Delete(string name) {
        int hr = DeleteAppContainerProfile(name);
        if (hr != 0) Marshal.ThrowExceptionForHR(hr < 0 ? hr : unchecked((int)0x80004005));
    }
}
'@
$name = 'MoXu.Nmt.Probe.' + [guid]::NewGuid().ToString('N')
$root = Join-Path $env:RUNNER_TEMP $name
$stage = Join-Path $root 'fixture'
$target = Join-Path $root 'target'
$created = $false
New-Item -ItemType Directory -Path $stage | Out-Null
try {
    & cargo build --manifest-path spikes/ipc/Cargo.toml --locked --bin nmt-fixture --target-dir $target
    if ($LASTEXITCODE -ne 0) { throw 'Fixture build failed' }
    $exe = Join-Path $stage 'nmt-fixture.exe'
    Copy-Item -LiteralPath (Join-Path $target 'debug/nmt-fixture.exe') -Destination $exe
    $sid = [MoxuProbeProfile]::Create($name)
    $created = $true
    # Root traversal only; no inherited grant on the sibling build target.
    & icacls $root /grant ("*" + $sid + ':(RX)')
    if ($LASTEXITCODE -ne 0) { throw 'Probe root traversal grant failed' }
    & icacls $stage /grant ("*" + $sid + ':(OI)(CI)(RX)') /T
    if ($LASTEXITCODE -ne 0) { throw 'Fixture RX grant failed' }
    $env:MOXU_PROBE_EXE = $exe
    $env:MOXU_PROBE_SID = $sid
    $env:MOXU_PROBE_LOCALAPPDATA = [MoxuProbeProfile]::Folder($sid)
    if (![IO.Path]::IsPathRooted($env:MOXU_PROBE_LOCALAPPDATA)) { throw 'Invalid profile folder' }
    $env:MOXU_PROBE_SENTINEL = 'synthetic-not-inherited'
    $since = [datetimeoffset]::UtcNow
    & cargo test --manifest-path spikes/ipc/Cargo.toml --locked --target-dir $target --test nmt_appcontainer -- --ignored --nocapture | Tee-Object -Variable observations
    if ($LASTEXITCODE -ne 0) { throw 'AppContainer probe failed' }
    if (@($observations | Where-Object { $_ -ceq 'APPCONTAINER_ENV_PASS token_sid=true capabilities=0 reaped=true' }).Count -ne 1 -or @($observations | Where-Object { $_ -ceq 'APPCONTAINER_OBSERVATIONS_COMPLETE' }).Count -ne 1) { throw 'Missing probe prerequisites' }
    foreach ($family in @('v4','v6')) {
        $pattern = "^APPCONTAINER_NETWORK_OBSERVED family=$family port=(\d+) outcome=(denied|timeout) controls=2$"
        $rows = @($observations | Where-Object { $_ -cmatch $pattern })
        if ($rows.Count -ne 1 -or $rows[0] -cnotmatch $pattern) { throw "Missing valid $family observation" }
        $port = [int]$Matches[1]
        $outcome = $Matches[2]
        if ($port -lt 1 -or $port -gt 65535) { throw 'Invalid synthetic port' }
        if ($outcome -ceq 'timeout') {
            $address = if ($family -ceq 'v4') { '127.0.0.1' } else { '::1' }
            Assert-MoxuLoopbackDrop -Address $address -Port $port -Since $since -Root $root
            "APPCONTAINER_NETWORK_PASS $family proof=wfp-appcontainer-loopback controls=2"
        } else {
            "APPCONTAINER_NETWORK_PASS $family proof=wsaeacces controls=2"
        }
    }
    'APPCONTAINER_PROBE_PASS token_sid=true capabilities=0 reaped=true environment=true'
} finally {
    Remove-Item Env:MOXU_PROBE_EXE,Env:MOXU_PROBE_SID,Env:MOXU_PROBE_LOCALAPPDATA,Env:MOXU_PROBE_SENTINEL -ErrorAction SilentlyContinue
    try {
        if ($created) {
            [MoxuProbeProfile]::Delete($name)
            "APPCONTAINER_PROFILE_DELETED"
        }
    } finally {
        Remove-Item -LiteralPath $root -Recurse -Force
    }
}
