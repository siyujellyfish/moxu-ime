# Same-build native AppContainer research only. Fresh profile and private
# copies of exactly one model direction and the verified runtime. No global
# firewall changes, inherited credentials, network exemption or fallback.
param([Parameter(Mandatory)][string]$Root, [string]$ResidentRoot)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64' -or $env:CI -ne 'true') {
    throw 'Disposable Windows x64 CI runner required'
}
if (Test-Path Env:MOXU_NATIVE_APPCONTAINER_SID) { throw 'Unexpected existing native SID' }
if (-not ('MoxuNativeProfile' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Security.Principal;
public static class MoxuNativeProfile {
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
}
$direction = $env:MOXU_NATIVE_DIRECTION
$assets = switch -CaseSensitive ($direction) {
    'zh-Hant-en' { @('model.zhen.intgemm.alphas.bin','srcvocab.zhen.spm','trgvocab.zhen.spm','lex.50.50.zhen.s2t.bin') }
    'en-zh-Hant' { @('model.enzh.intgemm.alphas.bin','srcvocab.enzh.spm','trgvocab.enzh.spm','lex.50.50.enzh.s2t.bin') }
    default { throw 'Unexpected direction' }
}
$assets = @($assets) + 'workspace-16.yml'
$name = 'MoXu.Nmt.Native.' + [guid]::NewGuid().ToString('N')
$stage = Join-Path $Root $name
$runtime = Join-Path $stage 'runtime'
$models = Join-Path $stage 'models'
$model = Join-Path $models $direction
$originalExe = $env:MOXU_NATIVE_EXE
$originalModels = $env:MOXU_NATIVE_MODELS
$originalRuntime = Split-Path -Parent $originalExe
$created = $false
function Copy-Exact([string]$Source,[string]$Destination) {
    $item = Get-Item -LiteralPath $Source
    if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Invalid native staging source' }
    Copy-Item -LiteralPath $Source -Destination $Destination
    $copy = Get-Item -LiteralPath $Destination
    if ($copy.Length -ne $item.Length -or (Get-FileHash -LiteralPath $Source -Algorithm SHA256).Hash -cne (Get-FileHash -LiteralPath $Destination -Algorithm SHA256).Hash) { throw 'Native staging copy identity mismatch' }
}
function Grant-Scoped([string]$Path,[string]$Rights) {
    & icacls $Path /grant ("*" + $sid + ":" + $Rights)
    if ($LASTEXITCODE -ne 0) { throw 'Scoped native ACL grant failed' }
}
try {
    New-Item -ItemType Directory -Path $runtime,$model | Out-Null
    foreach ($file in @('native-sample.exe','bergamot.dll')) {
        Copy-Exact (Join-Path $originalRuntime $file) (Join-Path $runtime $file)
    }
    foreach ($file in $assets) {
        Copy-Exact (Join-Path (Join-Path $originalModels $direction) $file) (Join-Path $model $file)
    }
    # Retain original independently recorded same-build pins; never learn
    # replacements from the staged runtime. VerifiedNmt checks model pins.
    $sid = [MoxuNativeProfile]::Create($name)
    $created = $true
    foreach ($dir in @($stage,$runtime,$models,$model)) { Grant-Scoped $dir '(RX)' }
    foreach ($file in @('native-sample.exe','bergamot.dll')) { Grant-Scoped (Join-Path $runtime $file) '(RX)' }
    foreach ($file in $assets) { Grant-Scoped (Join-Path $model $file) '(R)' }
    "NATIVE_ISOLATION_STAGE $direction runtime=2 assets=$($assets.Count) explicit_sid_rx_r=true"
    $env:MOXU_NATIVE_EXE = Join-Path $runtime 'native-sample.exe'
    $env:MOXU_NATIVE_MODELS = $models
    $env:MOXU_NATIVE_APPCONTAINER_SID = $sid
    & cargo test --manifest-path spikes/ipc/Cargo.toml --locked --test nmt_native -- --ignored --nocapture | Tee-Object -Variable observations
    if ($LASTEXITCODE -ne 0) { throw 'Isolated native inference failed' }
    if (@($observations | Where-Object { $_ -ceq "NATIVE_SUPERVISOR_PASS $direction isolated=true" }).Count -ne 1 -or @($observations | Where-Object { $_ -ceq "NATIVE_WORKER_PASS $direction requests=40 reaped=true verified=true job=true" }).Count -ne 1) {
        throw 'Missing isolated native completion marker'
    }
    if (@($observations | Where-Object { $_ -ceq "NATIVE_SERVICE_PASS $direction requests=2 cold=true revoked=true reaped=true" }).Count -ne 1) { throw 'Missing isolated service completion marker' }
    & cargo run --manifest-path spikes/ipc/Cargo.toml --locked --bin moxu-ipc-spike -- server-nmt-native | Tee-Object -Variable pipeObservations
    if ($LASTEXITCODE -ne 0) { throw 'Isolated native pipe fixture failed' }
    if (@($pipeObservations | Where-Object { $_ -ceq "NATIVE_PIPE_PASS $direction requests=2 parity=true revoked=true disconnected=true pending_discarded=true reaped=true" }).Count -ne 1) { throw 'Missing native pipe completion marker' }
    $memoryPattern = "^NATIVE_PIPE_MEMORY $direction samples=\d+ triplet_ws_bytes=\d+ triplet_private_bytes=\d+ service_at_ws_peak=\d+ host_at_ws_peak=\d+ worker_at_ws_peak=\d+ max_sample_us=\d+ scope=fixture$"
    if (@($pipeObservations | Where-Object { $_ -cmatch $memoryPattern }).Count -ne 1) { throw 'Missing native triplet memory observation' }
    & cargo test --manifest-path spikes/learning/Cargo.toml --locked --test module_worker -- --ignored --nocapture | Tee-Object -Variable resident
    if ($LASTEXITCODE -ne 0) { throw 'Native resident resource fixture failed' }
    if (@($resident | Where-Object { $_ -ceq "NATIVE_RESIDENT_PASS $direction requests=2 modules=4 learning_unchanged=true reaped=true scope=fixture_modules" }).Count -ne 1) { throw 'Missing resident resource completion marker' }
    $residentPattern = "^NATIVE_RESIDENT_MEMORY $direction samples=\d+ paired_ws_bytes=\d+ paired_private_bytes=\d+ service_at_ws_peak=\d+ worker_at_ws_peak=\d+ scope=fixture_modules$"
    if (@($resident | Where-Object { $_ -cmatch $residentPattern }).Count -ne 1) { throw 'Missing resident memory observation' }
    "NATIVE_ISOLATION_PASS $direction requests=40 service_requests=2 pipe_requests=2 pending_discarded=1 resident_requests=2"
    if ($ResidentRoot) {
        if (Test-Path Env:MOXU_NATIVE_RESIDENT_ROOT) { throw 'Unexpected resident override' }
        try {
            $env:MOXU_NATIVE_RESIDENT_ROOT = $ResidentRoot
            & cargo test --manifest-path spikes/learning/Cargo.toml --release --locked --test module_worker -- --ignored --nocapture | Tee-Object -Variable pinned
            if ($LASTEXITCODE -ne 0) { throw 'Pinned resident resource inference or memory screen failed' }
            if (@($pinned | Where-Object { $_ -ceq "NATIVE_RESIDENT_PASS $direction requests=2 modules=4 learning_unchanged=true reaped=true scope=pinned_modules" }).Count -ne 1) { throw 'Missing pinned resident completion marker' }
            if (@($pinned | Where-Object { $_ -cmatch $residentPattern.Replace('scope=fixture_modules','scope=pinned_modules') }).Count -ne 1) { throw 'Missing pinned resident memory observation' }
            "NATIVE_PINNED_RESIDENT_PASS $direction requests=2 pair_budget=400000000"
        } finally {
            Remove-Item Env:MOXU_NATIVE_RESIDENT_ROOT -ErrorAction SilentlyContinue
        }
    }
} finally {
    $env:MOXU_NATIVE_EXE = $originalExe
    $env:MOXU_NATIVE_MODELS = $originalModels
    Remove-Item Env:MOXU_NATIVE_APPCONTAINER_SID -ErrorAction SilentlyContinue
    try {
        if ($created) {
            [MoxuNativeProfile]::Delete($name)
            "NATIVE_ISOLATION_PROFILE_DELETED $direction"
        }
    } finally {
        if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
    }
}
