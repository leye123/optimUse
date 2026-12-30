<#
.SYNOPSIS
    Installs Rust System Optimizer (GUI + Background Windows Service) on Windows 10/11 x64.
.DESCRIPTION
    Copies release binaries to Program Files, optionally migrates existing local user config,
    registers and starts RustSystemOptimizerService via native SCM APIs, and creates a Start Menu shortcut.
#>
[CmdletBinding()]
param(
    [string]$BuildDir = (Join-Path (Split-Path $PSScriptRoot -Parent) "target\release"),
    [string]$InstallDir = "$env:ProgramFiles\RustSystemOptimizer",
    [ValidateSet("local-system", "local-service")]
    [string]$ServiceAccount = "local-system",
    [switch]$SkipService
)

$ErrorActionPreference = "Stop"

# Verify elevation
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "Please run installer\install.ps1 from an elevated (Administrator) PowerShell prompt."
}

$guiSrc = Join-Path $BuildDir "SystemOptimizer.exe"
$srvSrc = Join-Path $BuildDir "SystemOptimizerService.exe"

if (-not (Test-Path $guiSrc)) {
    throw "Missing $guiSrc. Run 'cargo build --release --workspace' first."
}
if (-not (Test-Path $srvSrc)) {
    throw "Missing $srvSrc. Run 'cargo build --release --workspace' first."
}

Write-Host "[1/5] Stopping existing service/GUI if running..." -ForegroundColor Cyan
$existingSrv = Join-Path $InstallDir "SystemOptimizerService.exe"
if (Test-Path $existingSrv) {
    try { & $existingSrv stop | Out-Null } catch {}
    Start-Sleep -Seconds 1
}
Get-Process -Name "SystemOptimizer" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

Write-Host "[2/5] Copying binaries to $InstallDir ..." -ForegroundColor Cyan
New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
Copy-Item -Path $guiSrc -Destination (Join-Path $InstallDir "SystemOptimizer.exe") -Force
Copy-Item -Path $srvSrc -Destination (Join-Path $InstallDir "SystemOptimizerService.exe") -Force

Write-Host "[3/5] Preparing ProgramData directory and migrating config..." -ForegroundColor Cyan
$programDataDir = Join-Path $env:ProgramData "RustSystemOptimizer"
New-Item -ItemType Directory -Path $programDataDir -Force | Out-Null
$localConfig = Join-Path $env:LOCALAPPDATA "RustSystemOptimizer\config.json"
$targetConfig = Join-Path $programDataDir "config.json"
if ((Test-Path $localConfig) -and -not (Test-Path $targetConfig)) {
    Copy-Item -Path $localConfig -Destination $targetConfig -Force
    Write-Host "  Migrated existing user config to $targetConfig"
}

if (-not $SkipService) {
    Write-Host "[4/5] Installing and starting RustSystemOptimizerService ($ServiceAccount)..." -ForegroundColor Cyan
    $srvExe = Join-Path $InstallDir "SystemOptimizerService.exe"
    $statusOut = & $srvExe status
    if ($statusOut -match "installed=true") {
        Write-Host "  Service already registered; starting..."
    } else {
        & $srvExe install --account $ServiceAccount
    }
    & $srvExe start
    & $srvExe status
} else {
    Write-Host "[4/5] Skipping Windows service registration (-SkipService specified)." -ForegroundColor Yellow
}

Write-Host "[5/5] Creating Start Menu shortcut..." -ForegroundColor Cyan
$startMenu = Join-Path $env:ProgramData "Microsoft\Windows\Start Menu\Programs"
$shortcutPath = Join-Path $startMenu "Rust System Optimizer.lnk"
$wsh = New-Object -ComObject WScript.Shell
$sc = $wsh.CreateShortcut($shortcutPath)
$sc.TargetPath = Join-Path $InstallDir "SystemOptimizer.exe"
$sc.WorkingDirectory = $InstallDir
$sc.Description = "Rust System Optimizer — Windows Process & Memory Management"
$sc.Save()

Write-Host "`nInstallation complete! Launch 'Rust System Optimizer' from Start Menu." -ForegroundColor Green
