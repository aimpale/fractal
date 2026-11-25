# build.ps1 - offline build for the Fractal source checkout.
# Runs from the repository root and keeps build output and temporary files
# inside repo\target. All ten package builds run even if an earlier one
# fails; the script exits with the code of the first non-zero build.

[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

$repo = $PSScriptRoot
Set-Location -LiteralPath $repo

$target = Join-Path $repo 'target'
$tmp = Join-Path $target 'tmp'
$env:CARGO_TARGET_DIR = $target
$env:TMP = $tmp
$env:TEMP = $tmp
New-Item -ItemType Directory -Force -Path $tmp | Out-Null

$manifests = @(
    'execution/Cargo.toml'
    'window/Cargo.toml'
    'control/Cargo.toml'
    'mem/Cargo.toml'
    'codebox/Cargo.toml'
    'graph/Cargo.toml'
    'packaging/Cargo.toml'
    'tests/release/Cargo.toml'
    'tests/codebox/Cargo.toml'
    'tests/after-working-window/Cargo.toml'
)

$firstFailure = 0
foreach ($manifest in $manifests) {
    Write-Output ("==> cargo build --release --offline --manifest-path {0}" -f $manifest)
    & cargo build --release --offline --manifest-path $manifest
    $code = $LASTEXITCODE
    Write-Output ("==> {0}: exit {1}" -f $manifest, $code)
    if ($code -ne 0 -and $firstFailure -eq 0) {
        $firstFailure = $code
    }
}

Write-Output ("==> build.ps1: exit {0}" -f $firstFailure)
exit $firstFailure
