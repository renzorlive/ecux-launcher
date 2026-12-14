<#
.SYNOPSIS
    Build OpenLauncher.exe (Rust) and copy it to the repository root.

.EXAMPLE
    .\build.ps1               # Release build -> .\OpenLauncher.exe
    .\build.ps1 -Test         # Run cargo test --workspace + release build
    .\build.ps1 -Run          # Build and launch .\OpenLauncher.exe
    .\build.ps1 -DebugBuild   # Fast debug build -> .\OpenLauncher.exe
    .\build.ps1 -Clean        # Clean target\ before building
#>
[CmdletBinding()]
param(
    [switch]$DebugBuild,
    [switch]$Test,
    [switch]$Run,
    [switch]$Clean
)

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$manifest = Join-Path $root 'Cargo.toml'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host "Rust / Cargo was not found on PATH. Install it from https://rustup.rs/ and restart your terminal." -ForegroundColor Red
    exit 1
}

$sw = [Diagnostics.Stopwatch]::StartNew()

if ($Clean) {
    Write-Host "== Cleaning Cargo build cache ==" -ForegroundColor Cyan
    & cargo clean --manifest-path $manifest
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

if ($Test) {
    Write-Host "== Running workspace tests ==" -ForegroundColor Cyan
    & cargo test --manifest-path $manifest --workspace
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$profile = if ($DebugBuild) { 'debug' } else { 'release' }
$buildArgs = @('build', '--manifest-path', $manifest)
if (-not $DebugBuild) {
    $buildArgs += '--release'
}

Write-Host "== Building OpenLauncher ($profile) ==" -ForegroundColor Cyan
& cargo @buildArgs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$src = Join-Path $root "target\$profile\OpenLauncher.exe"
$dst = Join-Path $root 'OpenLauncher.exe'

if (-not (Test-Path $src)) {
    Write-Host "Expected binary not found at $src" -ForegroundColor Red
    exit 1
}

try {
    Copy-Item -Force $src $dst
} catch {
    Write-Host "Could not overwrite $dst (is OpenLauncher.exe currently running?). Close it and re-run .\build.ps1." -ForegroundColor Red
    exit 1
}

$sw.Stop()
$sizeMb = [Math]::Round((Get-Item $dst).Length / 1MB, 2)
Write-Host ("Built {0} ({1} MB) in {2:N1}s" -f $dst, $sizeMb, $sw.Elapsed.TotalSeconds) -ForegroundColor Green

if ($Run) {
    Start-Process -FilePath $dst -WorkingDirectory $root
}
