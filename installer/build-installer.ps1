<#
.SYNOPSIS
    Builds the standalone Windows x64 GUI Installer (RustSystemOptimizer-0.1.0-x64-Setup.exe)
    bundling both SystemOptimizer.exe and SystemOptimizerService.exe using NSIS 3.
#>
[CmdletBinding()]
param(
    [switch]$RebuildBinaries
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path $PSScriptRoot -Parent

# Read workspace package version dynamically from Cargo.toml
$cargoToml = Get-Content (Join-Path $RepoRoot "Cargo.toml") -Raw
if ($cargoToml -match '(?ms)\[workspace\.package\].*?version\s*=\s*"([^"]+)"') {
    $AppVersion = $Matches[1]
} else {
    $AppVersion = "0.1.0"
}
Write-Host "Packaging Rust System Optimizer v$AppVersion (Windows x64)..." -ForegroundColor Cyan

if ($RebuildBinaries) {
    Write-Host "[1/3] Building Vue 3 frontend..." -ForegroundColor Cyan
    Push-Location (Join-Path $RepoRoot "frontend")
    try {
        npm run build
        if ($LASTEXITCODE -ne 0) { throw "Frontend build failed" }
    } finally {
        Pop-Location
    }

    Write-Host "[2/3] Building Rust Release workspace..." -ForegroundColor Cyan
    Push-Location $RepoRoot
    try {
        $env:NO_PROXY = "*"
        cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) { throw "Cargo release build failed" }
    } finally {
        Pop-Location
    }
}

$guiExe = Join-Path $RepoRoot "target\release\SystemOptimizer.exe"
$srvExe = Join-Path $RepoRoot "target\release\SystemOptimizerService.exe"
if (-not (Test-Path $guiExe) -or -not (Test-Path $srvExe)) {
    throw "Release binaries missing in target\release\. Run with -RebuildBinaries or build workspace first."
}

# Locate makensis.exe (PATH, Tauri local cache, or standard Program Files)
$makensis = (Get-Command makensis.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source)
if (-not $makensis) {
    $candidates = @(
        (Join-Path $env:LOCALAPPDATA "tauri\NSIS\makensis.exe"),
        "C:\Program Files (x86)\NSIS\makensis.exe",
        "C:\Program Files\NSIS\makensis.exe"
    )
    foreach ($c in $candidates) {
        if (Test-Path $c) { $makensis = $c; break }
    }
}
if (-not $makensis) {
    throw "makensis.exe (NSIS 3) not found. Install NSIS 3 or run 'npx tauri build' once to populate %LOCALAPPDATA%\tauri\NSIS."
}

$outDir = Join-Path $RepoRoot "target\installer"
New-Item -ItemType Directory -Path $outDir -Force | Out-Null

Write-Host "[3/3] Compiling NSIS x64 Setup installer via $makensis ..." -ForegroundColor Cyan
$nsiPath = Join-Path $PSScriptRoot "RustSystemOptimizer.nsi"
& $makensis /INPUTCHARSET UTF8 "/DAPP_VERSION=$AppVersion" $nsiPath
if ($LASTEXITCODE -ne 0) {
    throw "makensis failed with exit code $LASTEXITCODE"
}

$setupName = "RustSystemOptimizer-$AppVersion-x64-Setup.exe"
$setupExe = Join-Path $outDir $setupName
$hash = (Get-FileHash -Path $setupExe -Algorithm SHA256).Hash
Set-Content -Path "$setupExe.sha256" -Value "$hash  $setupName" -Encoding ASCII

$item = Get-Item $setupExe
Write-Host "`nInstaller created successfully!" -ForegroundColor Green
Write-Host "  Path:   $($item.FullName)"
Write-Host "  Size:   $([math]::Round($item.Length / 1MB, 2)) MB ($($item.Length) bytes)"
Write-Host "  SHA256: $hash"
