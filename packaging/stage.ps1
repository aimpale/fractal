# stage.ps1 - build and stage one release from a fully clean checkout.
#
# release.json keeps the deployed shape: artifacts[] are the four named
# binaries under bin/; runtime_resources[] are every tracked file under
# execution/resources, copied to resources/ with the committed source path in
# git_path. Only committed bytes are staged. The build target must live outside
# the checkout and is isolated per source revision, so another clone cannot mix
# binaries in. The stage directory is a sibling of the release directory by
# construction and becomes visible with one rename. Staging never touches a
# launcher; activation is a separate step after QA (packaging/activate.ps1).

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$DestinationRoot,
    [Parameter(Mandatory = $true)][string]$ReleaseId,
    [Parameter(Mandatory = $true)][string]$TargetDir,
    [string]$SourceRoot = (Split-Path -Parent $PSScriptRoot)
)

$ErrorActionPreference = 'Stop'
$ResourcePrefix = 'execution/resources/'
$repo = [IO.Path]::GetFullPath($SourceRoot)
$root = [IO.Path]::GetFullPath($DestinationRoot)
$target = [IO.Path]::GetFullPath($TargetDir)
$final = Join-Path $root $ReleaseId

function Test-Under([string]$Child, [string]$Parent) {
    $c = [IO.Path]::GetFullPath($Child).TrimEnd('\')
    $p = [IO.Path]::GetFullPath($Parent).TrimEnd('\')
    return $c.Equals($p, [StringComparison]::OrdinalIgnoreCase) -or
        $c.StartsWith($p + '\', [StringComparison]::OrdinalIgnoreCase)
}

function Get-SourceState {
    $head = @(& git -C $repo rev-parse --verify HEAD)
    if ($LASTEXITCODE -ne 0 -or $head.Count -eq 0) {
        throw "cannot read the source commit from $repo"
    }
    $commit = ([string]$head[0]).Trim()
    if ($commit -notmatch '^[0-9a-fA-F]{40}$') {
        throw "source commit is not 40 hex: $commit"
    }
    $status = @(& git -C $repo status --porcelain --untracked-files=all)
    if ($LASTEXITCODE -ne 0) {
        throw "git status failed in $repo"
    }
    if ($status.Count -gt 0) {
        throw "source checkout is not clean; commit or remove: " + (($status | Select-Object -First 5) -join '; ')
    }
    return $commit.ToLowerInvariant()
}

if ($ReleaseId -notmatch '^[A-Za-z0-9][A-Za-z0-9._-]*$') {
    throw "ReleaseId must be a plain directory name: $ReleaseId"
}
if (Test-Under $target $repo) {
    throw "TargetDir must live outside the source checkout so no build output can dirty the frozen source: $target"
}
if (Test-Path -LiteralPath $final) {
    throw "release already exists: $final"
}
foreach ($required in @('execution/Cargo.toml', 'window/Cargo.toml', 'packaging/Cargo.toml', 'graph/Cargo.toml')) {
    if (-not (Test-Path -LiteralPath (Join-Path $repo $required) -PathType Leaf)) {
        throw "source manifest missing: $required"
    }
}
Get-Command git -ErrorAction Stop | Out-Null
Get-Command cargo -ErrorAction Stop | Out-Null

$source = Get-SourceState
$binaries = @(
    @{ Name = 'fractal-window.exe'; Manifest = 'window/Cargo.toml' },
    @{ Name = 'fractal.exe'; Manifest = 'execution/Cargo.toml' },
    @{ Name = 'fractal-release.exe'; Manifest = 'packaging/Cargo.toml' },
    @{ Name = 'fgraph.exe'; Manifest = 'graph/Cargo.toml' }
)
$resources = @(& git -C $repo ls-files -- $ResourcePrefix | Sort-Object)
if ($LASTEXITCODE -ne 0 -or $resources.Count -eq 0) {
    throw "no tracked runtime resources under $ResourcePrefix"
}

# One target per source revision: a concurrent clone building another revision
# cannot overwrite these binaries.
$buildDir = Join-Path $target $source.Substring(0, 12)
foreach ($binary in $binaries) {
    Write-Output ("==> build {0}" -f $binary.Name)
    & cargo build --release --offline --locked --manifest-path (Join-Path $repo $binary.Manifest) --target-dir $buildDir
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed for $($binary.Manifest) (exit $LASTEXITCODE)"
    }
}
if ((Get-SourceState) -ne $source) {
    throw "source commit changed during the build; refusing to stage"
}

New-Item -ItemType Directory -Force -Path $root | Out-Null
$stage = Join-Path $root ('.stage-' + $ReleaseId + '-' + [Guid]::NewGuid().ToString('N'))
try {
    New-Item -ItemType Directory -Path $stage | Out-Null
    $artifacts = @()
    foreach ($binary in $binaries) {
        $releasePath = 'bin/' + $binary.Name
        $staged = Join-Path $stage $releasePath
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $staged) | Out-Null
        Copy-Item -LiteralPath (Join-Path $buildDir ('release/' + $binary.Name)) -Destination $staged
        $artifacts += [ordered]@{
            path = $releasePath
            sha256 = (([BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash([IO.File]::ReadAllBytes($staged)))).Replace('-', '')).ToLowerInvariant()
            bytes = (Get-Item -LiteralPath $staged).Length
        }
    }
    $runtimeResources = @()
    foreach ($relative in $resources) {
        if (-not $relative.StartsWith($ResourcePrefix)) {
            throw "unexpected tracked resource path: $relative"
        }
        $releasePath = 'resources/' + $relative.Substring($ResourcePrefix.Length)
        $staged = Join-Path $stage $releasePath
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $staged) | Out-Null
        Copy-Item -LiteralPath (Join-Path $repo $relative) -Destination $staged
        $runtimeResources += [ordered]@{
            path = $releasePath
            git_path = $relative
            sha256 = (([BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash([IO.File]::ReadAllBytes($staged)))).Replace('-', '')).ToLowerInvariant()
            bytes = (Get-Item -LiteralPath $staged).Length
        }
    }

    $manifest = [ordered]@{
        schema = 'fractal-release/1'
        release_id = $ReleaseId
        source = $source
        mode = 'release'
        artifacts = $artifacts
        runtime_resources = $runtimeResources
        saved_utc = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
    }
    $manifestPath = Join-Path $stage 'release.json'
    $json = (($manifest | ConvertTo-Json -Depth 6) -replace "`r`n", "`n") + "`n"
    [IO.File]::WriteAllText($manifestPath, $json, (New-Object Text.UTF8Encoding($false)))

    & (Join-Path $stage 'bin/fractal-release.exe') verify --manifest $manifestPath --json | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "packaging verification failed (exit $LASTEXITCODE)"
    }
    if ((Get-SourceState) -ne $source) {
        throw "source commit changed during staging; refusing to publish"
    }
    if (Test-Path -LiteralPath $final) {
        throw "release appeared during staging: $final"
    }
    [IO.Directory]::Move($stage, $final)
    Write-Output ("==> published {0} ({1} artifacts, {2} runtime resources, source {3})" -f $final, $artifacts.Count, $runtimeResources.Count, $source)
}
finally {
    if (Test-Path -LiteralPath $stage -PathType Container) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
