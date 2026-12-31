param([Parameter(Mandatory)][string]$MarianRoot)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') { throw 'Windows x64 CI required' }
$plan = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'marian-scorer-move.json') -Raw | ConvertFrom-Json
$root = (Resolve-Path -LiteralPath $MarianRoot).Path
$head = & git -C $root rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or $head -cne $plan.pin) { throw 'Marian source identity mismatch' }
# Validate ALL files/anchors before writing any. Normalize checkout CRLF only;
# git blob identity is independently checked with repository filters.
$pending = @()
foreach ($file in $plan.files) {
    $path = Join-Path $root $file.path
    $dirty = & git -C $root status --porcelain -- $file.path
    if ($LASTEXITCODE -ne 0 -or $dirty) { throw "Source already modified: $($file.path)" }
    $blob = & git -C $root rev-parse "HEAD:$($file.path)"
    if ($LASTEXITCODE -ne 0 -or $blob -cne $file.git_blob) { throw "Blob identity mismatch: $($file.path)" }
    $text = [IO.File]::ReadAllText($path).Replace("`r`n","`n")
    foreach ($replacement in $file.replacements) {
        if ([regex]::Matches($text,[regex]::Escape($replacement.before)).Count -ne 1) {
            throw "Scorer move anchor mismatch: $($file.path)"
        }
        $text = $text.Replace($replacement.before,$replacement.after)
    }
    $pending += [pscustomobject]@{ path=$path; relative=$file.path; text=$text }
}
foreach ($file in $pending) {
    [IO.File]::WriteAllText($file.path,$file.text,[Text.UTF8Encoding]::new($false))
    "SCORER_MOVE_PATCH $($file.relative) $((Get-FileHash -LiteralPath $file.path -Algorithm SHA256).Hash.ToLowerInvariant())"
}
& git -C $root diff --check -- src/translator/scorers.h src/translator/scorers.cpp
if ($LASTEXITCODE -ne 0) { throw 'Scorer patch diff check failed' }
& git -C $root diff -- src/translator/scorers.h src/translator/scorers.cpp
if ($LASTEXITCODE -ne 0) { throw 'Scorer patch diff failed' }
