param(
    [string]$Root = 'C:\',
    [switch]$Verify
)
# Independent return to the verified working dsh configuration of 10.11.2026 (DSH-05).
# Pure Windows PowerShell 5.1: no dsh, no Python, no npm, no Conda, no old Fractal repos.
# The launcher it restores starts C:\Python315\pythonw.exe C:\dsdev\desktop.py.
$ErrorActionPreference = 'Stop'

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$src = Join-Path $here 'dsdev'
if (-not (Test-Path -LiteralPath $src)) { throw "working copy not found: $src" }

$files = Get-ChildItem -LiteralPath $src -Recurse -File
$restored = 0
$failed = 0

foreach ($f in $files) {
    $rel = $f.FullName.Substring($src.Length).TrimStart('\')
    $dst = Join-Path (Join-Path $Root 'dsdev') $rel
    $dir = Split-Path -Parent $dst
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    if ($Verify) {
        if (-not (Test-Path -LiteralPath $dst)) {
            Write-Output ("MISSING  {0}" -f $rel)
            $failed++
            continue
        }
        $a = (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash
        $b = (Get-FileHash -LiteralPath $dst -Algorithm SHA256).Hash
        if ($a -eq $b) { Write-Output ("OK       {0}" -f $rel); $restored++ }
        else { Write-Output ("MISMATCH {0}" -f $rel); $failed++ }
        continue
    }
    Copy-Item -LiteralPath $f.FullName -Destination $dst -Force
    $a = (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash
    $b = (Get-FileHash -LiteralPath $dst -Algorithm SHA256).Hash
    if ($a -eq $b) {
        Write-Output ("restored {0}" -f $rel)
        $restored++
    } else {
        Write-Output ("FAILED   {0}" -f $rel)
        $failed++
    }
}

Write-Output ""
Write-Output ("root: {0}" -f $Root)
Write-Output ("ok: {0}, failed: {1}" -f $restored, $failed)
if ($failed -gt 0) { exit 1 }
exit 0
