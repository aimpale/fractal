# build.ps1 - offline build for the Fractal source checkout.
# All ten package builds run even if an earlier one fails. A supplied target
# keeps the build and its temporary files together outside the source checkout.

[CmdletBinding()]
param([string]$TargetDir)

$ErrorActionPreference = 'Stop'

$repo = $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($TargetDir)) {
    $TargetDir = 'target'
}
if (-not [IO.Path]::IsPathRooted($TargetDir)) {
    $TargetDir = Join-Path $repo $TargetDir
}
$target = [IO.Path]::GetFullPath($TargetDir)
$tmp = Join-Path $target 'tmp'

$savedEnvironment = @{
    CARGO_TARGET_DIR = $env:CARGO_TARGET_DIR
    TMP = $env:TMP
    TEMP = $env:TEMP
    TMPDIR = $env:TMPDIR
}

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
Push-Location -LiteralPath $repo
try {
    New-Item -ItemType Directory -Force -Path $tmp | Out-Null
    $env:CARGO_TARGET_DIR = $target
    $env:TMP = $tmp
    $env:TEMP = $tmp
    $env:TMPDIR = $tmp

    foreach ($manifest in $manifests) {
        Write-Output ("==> cargo build --release --offline --locked --manifest-path {0}" -f $manifest)
        & cargo build --release --offline --locked --manifest-path $manifest
        $code = $LASTEXITCODE
        Write-Output ("==> {0}: exit {1}" -f $manifest, $code)
        if ($code -ne 0 -and $firstFailure -eq 0) {
            $firstFailure = $code
        }
    }
}
finally {
    foreach ($name in $savedEnvironment.Keys) {
        [Environment]::SetEnvironmentVariable($name, $savedEnvironment[$name], 'Process')
    }
    Pop-Location
}

Write-Output ("==> build.ps1: exit {0}" -f $firstFailure)
exit $firstFailure
