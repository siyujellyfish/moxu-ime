param([Parameter(Mandatory)][string]$MarianRoot)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') { throw 'Windows x64 CI required' }
$plan = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'marian-scorer-release.json') -Raw | ConvertFrom-Json
$marian = (Resolve-Path -LiteralPath $MarianRoot).Path
$bergamot = (Resolve-Path -LiteralPath (Join-Path $marian '../..')).Path
$roots = @{ marian=$marian; bergamot=$bergamot }
foreach ($key in @('marian','bergamot')) {
    $pin = & git -C $roots[$key] rev-parse HEAD
    if ($LASTEXITCODE -ne 0 -or $pin -cne $plan.$key) { throw "Source identity mismatch: $key" }
}
$pending = @()
foreach ($file in $plan.files) {
    $root = $roots[$file.root]
    $path = Join-Path $root $file.path
    $blob = & git -C $root rev-parse "HEAD:$($file.path)"
    if ($LASTEXITCODE -ne 0 -or $blob -cne $file.git_blob) { throw "Blob identity mismatch: $($file.path)" }
    if ($file.sha256_before) {
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() -cne $file.sha256_before) { throw 'Scorer move preimage mismatch' }
    } else {
        $dirty = & git -C $root status --porcelain -- $file.path
        if ($LASTEXITCODE -ne 0 -or $dirty) { throw "Unexpected source change: $($file.path)" }
    }
    $text = [IO.File]::ReadAllText($path).Replace("`r`n","`n")
    foreach ($replacement in $file.replacements) {
        if ([regex]::Matches($text,[regex]::Escape($replacement.before)).Count -ne 1) { throw "Release patch anchor mismatch: $($file.path)" }
        $text = $text.Replace($replacement.before,$replacement.after)
    }
    $pending += [pscustomobject]@{ root=$root; path=$path; relative=$file.path; text=$text }
}
foreach ($file in $pending) {
    [IO.File]::WriteAllText($file.path,$file.text,[Text.UTF8Encoding]::new($false))
    "SCORER_RELEASE_PATCH $($file.relative) $((Get-FileHash -LiteralPath $file.path -Algorithm SHA256).Hash.ToLowerInvariant())"
    & git -C $file.root diff --check -- $file.relative
    if ($LASTEXITCODE -ne 0) { throw 'Release patch diff check failed' }
    & git -C $file.root diff -- $file.relative
    if ($LASTEXITCODE -ne 0) { throw 'Release patch diff failed' }
}
