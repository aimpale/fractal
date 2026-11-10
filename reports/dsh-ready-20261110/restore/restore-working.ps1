param(
    [string]$Root = 'C:\',
    [switch]$Verify,
    [string]$Source = '',
    [string]$Manifest = ''
)
# Independent return to the verified working dsh configuration of 10.11.2026 (DSH-05/DSH-06).
# Pure Windows PowerShell 5.1: no dsh, no Python, no npm, no Conda, no old Fractal repos.
#
# Safety rules (DSH-06 R1):
#   * the expected seven files and their SHA256 come from an independently saved
#     manifest (`expected-SHA256.txt`, derived from the published hashes/after.txt,
#     never from the source under test);
#   * the source is validated by exact composition and by SHA256 BEFORE the first write;
#     the composition is enumerated with -Force, so hidden files and files inside
#     hidden directories count as extra entries instead of being skipped;
#   * an empty, incomplete, extra or modified source, and a damaged or unreadable
#     manifest, end with a non-zero exit and leave the destination untouched;
#   * -Verify only reads: it creates no directory and no file.
#
# Exit codes: 0 ok, 2 manifest problem, 3 source problem, 4 destination problem
# during -Verify, 5 write or post-copy mismatch.
$ErrorActionPreference = 'Stop'

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
if (-not $Source) { $Source = Join-Path $here 'dsdev' }
if (-not $Manifest) { $Manifest = Join-Path $here 'expected-SHA256.txt' }

# The allowed composition is fixed here, not taken from the tested source.
# Manifest paths are relative to -Root (they start with dsdev/); source paths are
# relative to -Source, so the same seven entries are named without that prefix.
$Allowed = @(
    'dsdev/desktop.py',
    'dsdev/launch-desktop.cmd',
    'dsdev/AGENTS.md',
    'dsdev/package.json',
    'dsdev/cordis.patch.yml',
    'dsdev/profiles/desktop/cordis.patch.yml',
    'dsdev/profiles/desktop/package.json'
)
$AllowedSource = @($Allowed | ForEach-Object { $_.Substring('dsdev/'.Length) })

function Fail([int]$code, [string]$message) {
    Write-Output ("RESTORE ERROR: {0}" -f $message)
    exit $code
}

# ---------- manifest ----------
if (-not (Test-Path -LiteralPath $Manifest -PathType Leaf)) {
    Fail 2 ("manifest not found: {0}" -f $Manifest)
}
try {
    $lines = @(Get-Content -LiteralPath $Manifest -Encoding ASCII)
} catch {
    Fail 2 ("manifest unreadable: {0}" -f $Manifest)
}
$expected = @{}
foreach ($line in $lines) {
    $trimmed = $line.Trim()
    if ($trimmed.Length -eq 0 -or $trimmed.StartsWith('#')) { continue }
    $parts = $trimmed -split '\s+', 2
    if ($parts.Count -ne 2) { Fail 2 ("manifest line malformed: {0}" -f $trimmed) }
    $hash = $parts[0].ToLowerInvariant()
    $rel = $parts[1].Trim().Replace('\', '/')
    if ($hash -notmatch '^[0-9a-f]{64}$') {
        Fail 2 ("manifest hash is not 64 hex characters: {0}" -f $parts[0])
    }
    if ($expected.ContainsKey($rel)) { Fail 2 ("manifest repeats a path: {0}" -f $rel) }
    $expected[$rel] = $hash
}
if ($expected.Count -ne $Allowed.Count) {
    Fail 2 ("manifest lists {0} entries, expected {1}" -f $expected.Count, $Allowed.Count)
}
foreach ($rel in $Allowed) {
    if (-not $expected.ContainsKey($rel)) { Fail 2 ("manifest misses an allowed file: {0}" -f $rel) }
}
foreach ($rel in $expected.Keys) {
    if ($Allowed -notcontains $rel) { Fail 2 ("manifest holds a file outside the allowed set: {0}" -f $rel) }
}
Write-Output ("manifest ok: {0} entries from {1}" -f $expected.Count, $Manifest)

# ---------- source: exact composition, then hashes ----------
if (-not (Test-Path -LiteralPath $Source -PathType Container)) {
    Fail 3 ("source not found: {0}" -f $Source)
}
$sourceFull = [IO.Path]::GetFullPath($Source).TrimEnd('\')
$files = @(Get-ChildItem -LiteralPath $Source -Recurse -File -Force -ErrorAction Stop)
$actual = @{}
foreach ($f in $files) {
    if (-not $f.FullName.StartsWith($sourceFull, [StringComparison]::OrdinalIgnoreCase)) {
        Fail 3 ("source entry outside the source tree: {0}" -f $f.FullName)
    }
    $rel = $f.FullName.Substring($sourceFull.Length).TrimStart('\').Replace('\', '/')
    $actual[$rel] = $f.FullName
}
if ($files.Count -eq 0) {
    Fail 3 ("source is empty: {0}" -f $Source)
}
$missing = @($AllowedSource | Where-Object { -not $actual.ContainsKey($_) })
$extra = @($actual.Keys | Where-Object { $AllowedSource -notcontains $_ })
if ($missing.Count -gt 0) { Fail 3 ("source is missing: {0}" -f ($missing -join ', ')) }
if ($extra.Count -gt 0) { Fail 3 ("source has files outside the allowed set: {0}" -f ($extra -join ', ')) }
if ($actual.Count -ne $AllowedSource.Count) {
    Fail 3 ("source holds {0} files, expected {1}" -f $actual.Count, $AllowedSource.Count)
}
$mismatched = @()
foreach ($rel in $AllowedSource) {
    $h = (Get-FileHash -LiteralPath $actual[$rel] -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($h -ne $expected['dsdev/' + $rel]) { $mismatched += $rel }
}
if ($mismatched.Count -gt 0) {
    Fail 3 ("source bytes do not match the manifest: {0}" -f ($mismatched -join ', '))
}
Write-Output ("source ok: {0}/{1} files match the manifest" -f $Allowed.Count, $Allowed.Count)

# ---------- verify: read only ----------
if ($Verify) {
    $missingAtDest = @()
    $badAtDest = @()
    foreach ($rel in $Allowed) {
        $dst = Join-Path $Root $rel.Replace('/', '\')
        if (-not (Test-Path -LiteralPath $dst -PathType Leaf)) {
            $missingAtDest += $rel
            continue
        }
        $h = (Get-FileHash -LiteralPath $dst -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($h -ne $expected[$rel]) { $badAtDest += $rel }
    }
    if ($missingAtDest.Count -gt 0) {
        Fail 4 ("verify: missing at destination: {0}" -f ($missingAtDest -join ', '))
    }
    if ($badAtDest.Count -gt 0) {
        Fail 4 ("verify: destination bytes differ from the manifest: {0}" -f ($badAtDest -join ', '))
    }
    Write-Output ("verify ok: {0}/{0} files match the manifest under {1}" -f $Allowed.Count, $Root)
    exit 0
}

# ---------- restore: first write happens after all checks above ----------
$written = 0
foreach ($rel in $AllowedSource) {
    $key = 'dsdev/' + $rel
    $dst = Join-Path $Root $key.Replace('/', '\')
    $dir = Split-Path -Parent $dst
    if (-not (Test-Path -LiteralPath $dir -PathType Container)) {
        try {
            New-Item -ItemType Directory -Path $dir -Force | Out-Null
        } catch {
            Fail 5 ("cannot create destination directory: {0}" -f $dir)
        }
    }
    try {
        Copy-Item -LiteralPath $actual[$rel] -Destination $dst -Force -ErrorAction Stop
    } catch {
        Fail 5 ("cannot write: {0}" -f $dst)
    }
    $h = (Get-FileHash -LiteralPath $dst -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($h -ne $expected[$key]) {
        Fail 5 ("written bytes differ from the manifest: {0}" -f $key)
    }
    $written++
}
Write-Output ("restore ok: {0}/{0} files written under {1}" -f $written, $Root)
exit 0
