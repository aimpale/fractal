# activate.ps1 - hand the existing launcher to a fully verified release.
#
# Staging (packaging/stage.ps1) produces an immutable release. This step runs
# after QA: the release's own fractal-release.exe verifies its manifest and
# bytes, and the report must declare exactly the selected bin/fractal-window.exe
# and its sibling bin/fractal.exe. -VerifyOnly then requires the shortcut to
# already launch that verified window, so it cannot report a green for a
# different release. Without -VerifyOnly the original .lnk is copied, only its
# target is changed, and the copy replaces the shortcut with File.Replace and a
# guarded backup. Arguments, icon, working directory and every other field come
# from the copy, never from a reconstruction. A shortcut that changed while it
# was read is left alone.

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Shortcut,
    [Parameter(Mandatory = $true)][string]$ReleaseRoot,
    [string]$ExpectedSource,
    [switch]$VerifyOnly
)

$ErrorActionPreference = 'Stop'
$shortcutPath = [IO.Path]::GetFullPath($Shortcut)
$releaseRoot = [IO.Path]::GetFullPath($ReleaseRoot)
$manifestPath = Join-Path $releaseRoot 'release.json'
$windowTarget = Join-Path $releaseRoot 'bin/fractal-window.exe'
$hostTarget = Join-Path $releaseRoot 'bin/fractal.exe'
$verifier = Join-Path $releaseRoot 'bin/fractal-release.exe'

function Get-PlainPath([string]$Path) {
    $plain = $Path -replace '^\\\\\?\\', ''
    try {
        return [IO.Path]::GetFullPath($plain)
    }
    catch {
        return $plain
    }
}

function Test-SameBytes([byte[]]$Left, [byte[]]$Right) {
    return ([Convert]::ToBase64String($Left) -ceq [Convert]::ToBase64String($Right))
}

function Get-RolePath($Report, [string]$Role, [string]$Expected) {
    $declared = @($Report.artifacts | Where-Object { $_.role -eq $Role })
    if ($declared.Count -ne 1) {
        throw "release manifest must declare exactly one $Role artifact, found $($declared.Count)"
    }
    $actual = Get-PlainPath ([string]$declared[0].path)
    if (-not $actual.Equals($Expected, [StringComparison]::OrdinalIgnoreCase)) {
        throw "verified $Role is $actual, not the selected $Expected"
    }
    return $actual
}

if (-not $shortcutPath.ToLowerInvariant().EndsWith('.lnk') -or
    -not (Test-Path -LiteralPath $shortcutPath -PathType Leaf)) {
    throw "Shortcut must be an existing .lnk file: $shortcutPath"
}
foreach ($required in @($manifestPath, $windowTarget, $hostTarget, $verifier)) {
    if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
        throw "release is incomplete, missing $required"
    }
}
if ((Split-Path -Leaf $releaseRoot).StartsWith('.stage-')) {
    throw "release directory is an unpublished stage: $releaseRoot"
}

if ($ExpectedSource) {
    if ($ExpectedSource -notmatch '^[0-9a-fA-F]{40}$') {
        throw "ExpectedSource must be 40 hex, got: $ExpectedSource"
    }
    $declared = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    if (-not ([string]$declared.source).Equals($ExpectedSource, [StringComparison]::OrdinalIgnoreCase)) {
        throw "release source $($declared.source) is not the expected $ExpectedSource"
    }
}

Write-Output ("==> verify {0}" -f $manifestPath)
$savedPreference = $ErrorActionPreference
$verifyText = ''
$verifyExit = 1
try {
    $ErrorActionPreference = 'Continue'
    $verifyText = ((& $verifier verify --manifest $manifestPath --json 2>&1) | ForEach-Object { "$_" }) -join "`n"
    $verifyExit = $LASTEXITCODE
}
finally {
    $ErrorActionPreference = $savedPreference
}
if ($verifyExit -ne 0) {
    throw "release verification failed (exit $verifyExit): $verifyText"
}
$report = $verifyText | ConvertFrom-Json
if (-not $report.ok) {
    throw "release verification did not report ok: $verifyText"
}
[void](Get-RolePath $report 'window_client' $windowTarget)
[void](Get-RolePath $report 'host_cli' $hostTarget)

$shell = New-Object -ComObject WScript.Shell
$old = $shell.CreateShortcut($shortcutPath)
$oldTarget = Get-PlainPath ([string]$old.TargetPath)
if ([string]::IsNullOrEmpty($oldTarget)) {
    throw "shortcut has no target: $shortcutPath"
}
if (-not $oldTarget.ToLowerInvariant().EndsWith('\bin\fractal-window.exe')) {
    throw "shortcut does not launch a Fractal release; refusing to replace an unrelated target: $oldTarget"
}
if (-not (Test-Path -LiteralPath $oldTarget -PathType Leaf)) {
    throw "shortcut target no longer exists: $oldTarget"
}
$sameRelease = $oldTarget.Equals($windowTarget, [StringComparison]::OrdinalIgnoreCase)

$summary = [ordered]@{
    shortcut = $shortcutPath
    release = $releaseRoot
    source = $report.source
    from = $oldTarget
    to = $windowTarget
    verify_only = [bool]$VerifyOnly
}
if ($VerifyOnly) {
    if (-not $sameRelease) {
        throw "shortcut launches $oldTarget, not the verified release window $windowTarget"
    }
    Write-Output ($summary | ConvertTo-Json -Compress)
    Write-Output 'verification ok; shortcut already launches this release'
    return
}
if ($sameRelease) {
    Write-Output ($summary | ConvertTo-Json -Compress)
    Write-Output 'shortcut already launches this release; nothing written'
    return
}

$oldRelease = Split-Path -Parent (Split-Path -Parent $oldTarget)
$oldHost = Join-Path $oldRelease 'bin/fractal.exe'
$busy = @(Get-Process -Name 'fractal-window', 'fractal' -ErrorAction SilentlyContinue | ForEach-Object {
        $path = $null
        try {
            $path = $_.Path
        }
        catch {
            return
        }
        if (-not $path) {
            return
        }
        $plain = Get-PlainPath $path
        foreach ($target in @($oldTarget, $oldHost, $windowTarget, $hostTarget)) {
            if ($plain.Equals($target, [StringComparison]::OrdinalIgnoreCase)) {
                $_
                return
            }
        }
    })
if ($busy.Count -gt 0) {
    $ids = ($busy | ForEach-Object { $_.Id }) -join ', '
    throw "a release process is running (pid $ids); close it before switching the shortcut"
}

$original = [IO.File]::ReadAllBytes($shortcutPath)
$tempPath = Join-Path (Split-Path -Parent $shortcutPath) ('.activate-' + [Guid]::NewGuid().ToString('N') + '.lnk')
$backupPath = Join-Path (Split-Path -Parent $shortcutPath) ('.activate-backup-' + [Guid]::NewGuid().ToString('N') + '.lnk')
$discardPath = Join-Path (Split-Path -Parent $shortcutPath) ('.activate-discard-' + [Guid]::NewGuid().ToString('N') + '.lnk')
$keepBackup = $false
try {
    Copy-Item -LiteralPath $shortcutPath -Destination $tempPath
    $next = $shell.CreateShortcut($tempPath)
    $next.TargetPath = $windowTarget
    $next.WorkingDirectory = [string]$old.WorkingDirectory
    $next.Save()

    $candidate = $shell.CreateShortcut($tempPath)
    if (-not (Get-PlainPath ([string]$candidate.TargetPath)).Equals($windowTarget, [StringComparison]::OrdinalIgnoreCase)) {
        throw "edited shortcut target differs from the original: '$($candidate.TargetPath)'"
    }
    foreach ($field in @('Arguments', 'WorkingDirectory', 'IconLocation', 'Description')) {
        if ([string]$candidate.$field -cne [string]$old.$field) {
            throw "edited shortcut $field differs from the original: '$($candidate.$field)' vs '$($old.$field)'"
        }
    }
    if ($candidate.WindowStyle -ne $old.WindowStyle) {
        throw "edited shortcut WindowStyle differs from the original"
    }
    if ([string]$candidate.Hotkey -cne [string]$old.Hotkey) {
        throw "edited shortcut Hotkey differs from the original"
    }
    $edited = [IO.File]::ReadAllBytes($tempPath)

    if (-not (Test-SameBytes $original ([IO.File]::ReadAllBytes($shortcutPath)))) {
        $keepBackup = $true
        throw "shortcut changed while it was being read; nothing written; pre-switch backup kept at $backupPath"
    }
    [IO.File]::Replace($tempPath, $shortcutPath, $backupPath)

    $check = $shell.CreateShortcut($shortcutPath)
    if (-not (Get-PlainPath ([string]$check.TargetPath)).Equals($windowTarget, [StringComparison]::OrdinalIgnoreCase)) {
        if (-not (Test-SameBytes $edited ([IO.File]::ReadAllBytes($shortcutPath)))) {
            $keepBackup = $true
            throw "shortcut changed during activation; left as it is; pre-switch backup kept at $backupPath"
        }
        $rollbackOk = $false
        $rollbackError = $null
        try {
            [IO.File]::Replace($backupPath, $shortcutPath, $discardPath)
            if (-not (Test-SameBytes $original ([IO.File]::ReadAllBytes($shortcutPath)))) {
                throw "restored bytes differ from the original"
            }
            $rollbackOk = $true
        }
        catch {
            $rollbackError = $_.Exception.Message
        }
        if ($rollbackOk) {
            throw "the switched shortcut did not read back; original restored"
        }
        $keepBackup = $true
        throw "the switched shortcut did not read back; rollback failed ($rollbackError); original backup kept at $backupPath"
    }
}
finally {
    if (Test-Path -LiteralPath $tempPath) {
        Remove-Item -LiteralPath $tempPath -Force
    }
    if (Test-Path -LiteralPath $discardPath) {
        Remove-Item -LiteralPath $discardPath -Force
    }
    if (-not $keepBackup -and (Test-Path -LiteralPath $backupPath)) {
        Remove-Item -LiteralPath $backupPath -Force
    }
}

Write-Output ($summary | ConvertTo-Json -Compress)
Write-Output "activated $shortcutPath -> $windowTarget"
