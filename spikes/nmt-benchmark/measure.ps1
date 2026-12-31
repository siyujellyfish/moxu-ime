# Shared measurement for research only; sample each fresh worker independently.
function Measure-Assets([string]$Engine,[string]$Direction,[string]$Dir,[string]$Root) {
    $size = (Get-ChildItem -LiteralPath $Dir -Recurse -File | Measure-Object Length -Sum).Sum
    $seven = Join-Path $env:ProgramFiles '7-Zip/7z.exe'
    if (!(Test-Path -LiteralPath $seven)) { throw '7-Zip required for comparable compression' }
    $archive = Join-Path $Root "$Engine-$Direction.7z"
    & $seven a -t7z -m0=lzma2 -mx=5 -mmt=2 -md=32m $archive "$Dir/*" | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Model compression failed' }
    "ASSET_RESULT $Engine $Direction raw_bytes=$size archive_bytes=$((Get-Item -LiteralPath $archive).Length)"
    Remove-Item -LiteralPath $archive
}
function Measure-Worker([string]$Engine,[string]$Direction,[string]$Exe,[string[]]$Arguments,[string]$Root) {
    $stdout = Join-Path $Root "$Engine-$Direction.stdout"
    $stderr = Join-Path $Root "$Engine-$Direction.stderr"
    $p = Start-Process -FilePath $Exe -ArgumentList $Arguments -PassThru -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    $ws = 0L; $private = 0L; $samples = 0
    $clock = [Diagnostics.Stopwatch]::StartNew()
    try {
        while (!$p.HasExited) {
            try {
                $p.Refresh()
                $ws = [Math]::Max($ws,$p.PeakWorkingSet64)
                $private = [Math]::Max($private,$p.PrivateMemorySize64)
                $samples++
            } catch { if (!$p.HasExited) { throw } }
            if ($clock.Elapsed.TotalSeconds -gt 600) { throw 'Worker deadline exceeded' }
            Start-Sleep -Milliseconds 20
        }
        $p.WaitForExit()
        if ($p.ExitCode -ne 0 -or $samples -eq 0 -or $ws -eq 0) { throw "Worker failed or unmeasured: $($p.ExitCode)" }
    } finally {
        if (!$p.HasExited) { $p.Kill(); $p.WaitForExit() }
        Get-Content -LiteralPath $stdout -Encoding UTF8
        Get-Content -LiteralPath $stderr -Encoding UTF8
        "WORKER_RESULT $Engine $Direction exit=$($p.ExitCode) peak_ws_bytes=$ws sampled_private_bytes=$private samples=$samples wall_ms=$($clock.ElapsedMilliseconds)"
        $p.Dispose()
    }
}
