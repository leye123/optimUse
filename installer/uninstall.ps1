<#
.SYNOPSIS
    Uninstalls Rust System Optimizer and its Windows background service cleanly.
#>
[CmdletBinding()]
param(
    [string]$InstallDir = "$env:ProgramFiles\RustSystemOptimizer",
    [switch]$PurgeData
)

$ErrorActionPreference = "Stop"

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "Please run installer\uninstall.ps1 from an elevated (Administrator) PowerShell prompt."
}

Write-Host "[1/4] Closing GUI..." -ForegroundColor Cyan
Get-Process -Name "SystemOptimizer" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

Write-Host "[2/4] Stopping and unregistering RustSystemOptimizerService..." -ForegroundColor Cyan
$srvExe = Join-Path $InstallDir "SystemOptimizerService.exe"
if (Test-Path $srvExe) {
    try { & $srvExe uninstall } catch { Write-Warning $_.Exception.Message }
}

Write-Host "[3/4] Removing application binaries and shortcuts..." -ForegroundColor Cyan
$shortcutPath = Join-Path $env:ProgramData "Microsoft\Windows\Start Menu\Programs\Rust System Optimizer.lnk"
if (Test-Path $shortcutPath) {
    Remove-Item -Path $shortcutPath -Force
}
if (Test-Path $InstallDir) {
    Remove-Item -Path $InstallDir -Recurse -Force
}

# Remove HKCU Run autostart key if present
try {
    Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "RustSystemOptimizer" -ErrorAction SilentlyContinue
} catch {}

if ($PurgeData) {
    Write-Host "[4/4] Purging ProgramData and LocalAppData databases/logs..." -ForegroundColor Yellow
    $pd = Join-Path $env:ProgramData "RustSystemOptimizer"
    $la = Join-Path $env:LOCALAPPDATA "RustSystemOptimizer"
    if (Test-Path $pd) { Remove-Item -Path $pd -Recurse -Force }
    if (Test-Path $la) { Remove-Item -Path $la -Recurse -Force }
} else {
    Write-Host "[4/4] Preserving user configuration and SQLite databases (pass -PurgeData to remove)." -ForegroundColor Cyan
}

Write-Host "`nUninstallation complete." -ForegroundColor Green
